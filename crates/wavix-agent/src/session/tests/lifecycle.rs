use super::*;

#[tokio::test]
async fn it_starts_listening_and_reports_speech_edges() {
    let mut rig = rig();
    assert_eq!(
        rig.next().await,
        Event::State {
            state: AgentState::Listening
        }
    );
    rig.inbound.send(Inbound::UserJoined).await.unwrap();
    // 0.6 s of tone (loud for the RMS gate), then 0.4 s of quiet noise.
    let mut pcm = tone(48_000, 600.0, 0.5, 0.6);
    pcm.extend(noise(7, 0.001, 48_000 * 4 / 10));
    rig.send(&pcm, 0).await;
    assert_eq!(
        rig.next().await,
        Event::Speech {
            phase: SpeechPhase::Start,
            ms: 0,
            turn: false
        }
    );
    match rig.next().await {
        Event::Speech {
            phase: SpeechPhase::End,
            ms,
            turn,
        } => {
            assert!(turn && (500..=700).contains(&ms), "{ms}");
        }
        other => panic!("{other:?}"),
    }
    rig.stop.notify_one();
    assert_eq!(rig.task.await.unwrap(), EndReason::Stopped);
}

#[tokio::test]
async fn a_sender_that_stops_is_ended_by_the_clock() {
    let mut rig = rig();
    rig.next().await;
    rig.inbound.send(Inbound::UserJoined).await.unwrap();
    rig.send(&tone(48_000, 600.0, 0.5, 0.5), 0).await;
    assert!(matches!(
        rig.next().await,
        Event::Speech {
            phase: SpeechPhase::Start,
            ..
        }
    ));
    settle().await;
    // Nothing else arrives (DTX); a second of clock time passes.
    rig.clock.advance(Duration::from_millis(1_000));
    match rig.next().await {
        Event::Speech {
            phase: SpeechPhase::End,
            turn: true,
            ..
        } => {}
        other => panic!("{other:?}"),
    }
    rig.stop.notify_one();
}

#[tokio::test]
async fn a_user_who_leaves_and_rejoins_with_a_restarted_clock_is_heard_again() {
    let mut rig = rig();
    rig.next().await;
    rig.inbound.send(Inbound::UserJoined).await.unwrap();
    // The first stay: well into the sender's clock.
    let mut pcm = tone(48_000, 600.0, 0.5, 0.8);
    pcm.extend(noise(7, 0.001, 48_000 * 6 / 10));
    rig.send(&pcm, 5_000_000).await;
    until(&mut rig, |e| {
        matches!(
            e,
            Event::Speech {
                phase: SpeechPhase::End,
                ..
            }
        )
    })
    .await;
    rig.inbound.send(Inbound::UserLeft).await.unwrap();
    // Back, with a clock that restarts at zero.
    rig.inbound.send(Inbound::UserJoined).await.unwrap();
    rig.send(&pcm, 0).await;
    until(&mut rig, |e| {
        matches!(
            e,
            Event::Speech {
                phase: SpeechPhase::Start,
                ..
            }
        )
    })
    .await;
    rig.stop.notify_one();
}

#[tokio::test]
async fn a_fake_vad_drives_the_events_without_any_audio_model() {
    struct Scripted(Arc<AtomicBool>);
    impl Vad for Scripted {
        fn probability(&mut self, _: &[f32]) -> anyhow::Result<f32> {
            Ok(if self.0.load(Ordering::SeqCst) {
                0.9
            } else {
                0.0
            })
        }
        fn reset(&mut self) {}
    }
    let speaking = Arc::new(AtomicBool::new(true));
    let mut rig = rig_with(Box::new(Scripted(speaking.clone())));
    rig.next().await;
    rig.inbound.send(Inbound::UserJoined).await.unwrap();
    // Any audio will do: the fake says "speech" for 0.4 s, then "silence".
    let pcm = tone(48_000, 300.0, 0.01, 0.4);
    rig.send(&pcm, 0).await;
    assert!(matches!(
        rig.next().await,
        Event::Speech {
            phase: SpeechPhase::Start,
            ..
        }
    ));
    speaking.store(false, Ordering::SeqCst);
    rig.send(&pcm, 19_200).await;
    assert!(matches!(
        rig.next().await,
        Event::Speech {
            phase: SpeechPhase::End,
            turn: true,
            ..
        }
    ));
    rig.stop.notify_one();
}

#[tokio::test]
async fn the_agent_leaves_after_30_seconds_alone() {
    let rig = rig();
    rig.inbound.send(Inbound::UserJoined).await.unwrap();
    settle().await;
    rig.inbound.send(Inbound::UserLeft).await.unwrap();
    settle().await;
    rig.clock.advance(Duration::from_millis(29_900));
    settle().await;
    assert!(!rig.task.is_finished(), "left at 29.9 s");
    rig.clock.advance(Duration::from_millis(200));
    let reason = tokio::time::timeout(Duration::from_secs(2), rig.task)
        .await
        .expect("still there at 30.1 s")
        .unwrap();
    assert_eq!(reason, EndReason::Alone);
}

#[tokio::test]
async fn a_user_who_never_comes_is_waited_for_30_seconds_only() {
    let rig = rig();
    settle().await;
    rig.clock.advance(Duration::from_secs(31));
    let reason = tokio::time::timeout(Duration::from_secs(2), rig.task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reason, EndReason::Alone);
}

#[tokio::test]
async fn a_user_who_comes_back_resets_the_wait() {
    let rig = rig();
    rig.inbound.send(Inbound::UserJoined).await.unwrap();
    rig.inbound.send(Inbound::UserLeft).await.unwrap();
    settle().await;
    rig.clock.advance(Duration::from_secs(20));
    rig.inbound.send(Inbound::UserJoined).await.unwrap();
    settle().await;
    rig.clock.advance(Duration::from_secs(20));
    settle().await;
    assert!(!rig.task.is_finished());
    rig.stop.notify_one();
    assert_eq!(rig.task.await.unwrap(), EndReason::Stopped);
}

#[tokio::test]
async fn a_closed_link_ends_the_session() {
    let rig = rig();
    drop(rig.inbound);
    assert_eq!(rig.task.await.unwrap(), EndReason::LinkClosed);
}

#[test]
fn the_alone_timer_is_pure() {
    let mut t = AloneTimer::new(Duration::from_secs(30), 1_000);
    assert!(!t.expired(30_999));
    assert!(t.expired(31_000));
    t.user_joined();
    assert!(!t.expired(1_000_000));
    t.user_left(5_000);
    t.user_left(9_000); // a second "left" does not restart the wait
    assert!(t.expired(35_000));
}
