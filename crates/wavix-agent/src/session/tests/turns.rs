use super::*;

#[tokio::test]
async fn a_turn_is_transcribed_sent_to_the_brain_and_its_reply_relayed() {
    let brain = ScriptedBrain {
        events: vec![
            BrainEvent::Delta("Hello there, ".into()),
            BrainEvent::Delta("how can I help?".into()),
            BrainEvent::Done,
        ],
        ..Default::default()
    };
    let asked = brain.asked.clone();
    let mut rig = rig_full(
        Box::new(RmsVad::default()),
        Box::new(ScriptedStt::new("hel", "hello")),
        brain,
    );
    speak_one_turn(&rig).await;
    let seen = until(&mut rig, |e| matches!(e, Event::Reply { .. })).await;
    let seen2 = until(&mut rig, |e| {
        matches!(
            e,
            Event::State {
                state: AgentState::Listening
            }
        )
    })
    .await;
    let all: Vec<_> = seen.into_iter().chain(seen2).collect();
    let has = |want: &Event| all.contains(want);
    assert!(
        has(&Event::Transcript {
            kind: TranscriptKind::Partial,
            turn: 1,
            text: "hel".into(),
            speaker: None
        }),
        "{all:?}"
    );
    assert!(
        has(&Event::Transcript {
            kind: TranscriptKind::Final,
            turn: 1,
            text: "hello".into(),
            speaker: None
        }),
        "{all:?}"
    );
    assert!(
        has(&Event::State {
            state: AgentState::Thinking
        }),
        "{all:?}"
    );
    let replies: Vec<_> = all
        .iter()
        .filter_map(|e| match e {
            Event::Reply { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(replies.concat().replace(' ', ""), "Hellothere,howcanIhelp?");
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].text, "hello");
    assert_eq!(asked[0].turn, 1);
    rig.stop.notify_one();
}

#[tokio::test]
async fn a_reply_is_spoken_as_opus_objects_with_its_latency_stages() {
    let brain = ScriptedBrain {
        events: vec![
            BrainEvent::Delta("Hello there. ".into()),
            BrainEvent::Delta("How can I help you today?".into()),
            BrainEvent::Done,
        ],
        ..Default::default()
    };
    let voice: Arc<dyn TextToSpeech> = Arc::new(crate::testing::FakeTts {
        language: Language::En,
        rate: 24_000,
    });
    let (mut rig, mut audio) = rig_voiced(
        Box::new(RmsVad::default()),
        Box::new(ScriptedStt::new("hel", "hello")),
        brain,
        Some(voice),
    );
    speak_one_turn(&rig).await;
    let mut seen = until(&mut rig, |e| matches!(e, Event::Reply { .. })).await;
    seen.extend(
        until(&mut rig, |e| {
            matches!(
                e,
                Event::State {
                    state: AgentState::Listening
                }
            )
        })
        .await,
    );
    assert!(
        seen.contains(&Event::State {
            state: AgentState::Speaking
        }),
        "{seen:?}"
    );
    let stages = seen.iter().find_map(|e| match e {
        Event::Latency { stages, .. } => Some(stages),
        _ => None,
    });
    let stages = stages.expect("a latency event");
    assert!(stages.contains_key("tts_first_audio"), "{stages:?}");
    assert_eq!(rig.metrics.stage_count("total"), 1);
    assert_eq!(rig.metrics.stage_count("stt_final"), 1);
    let mut objects = Vec::new();
    let mut ended = false;
    while let Ok(out) = audio.try_recv() {
        match out {
            AudioOut::Object { object, .. } => objects.push(object),
            AudioOut::End { .. } => ended = true,
        }
    }
    assert!(ended, "the reply's group is ended");
    // "Hello there." and "How can I help you today?": 30 letters, 40 ms
    // each, about 1.2 s of speech, 20 ms a frame.
    assert!(
        (50..=75).contains(&objects.len()),
        "{} objects",
        objects.len()
    );
    let first = wavix_proto::ObjectHeader::decode(&objects[0])
        .unwrap()
        .0
        .sequence;
    for (next, object) in (first..).zip(&objects) {
        let (header, packet) = wavix_proto::ObjectHeader::decode(object).unwrap();
        assert_eq!(header.sequence, next);
        assert!(!packet.is_empty());
    }
    rig.stop.notify_one();
}

#[tokio::test]
async fn an_empty_final_never_reaches_the_brain() {
    let brain = ScriptedBrain::default();
    let asked = brain.asked.clone();
    let mut rig = rig_full(
        Box::new(RmsVad::default()),
        Box::new(ScriptedStt::new("", "  ")),
        brain,
    );
    speak_one_turn(&rig).await;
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
    settle().await;
    settle().await;
    assert!(asked.lock().unwrap().is_empty());
    rig.stop.notify_one();
}

#[tokio::test]
async fn speaking_over_a_reply_aborts_the_brain_request() {
    let brain = ScriptedBrain {
        hang: true,
        ..Default::default()
    };
    let dropped = brain.dropped.clone();
    let asked = brain.asked.clone();
    let mut rig = rig_full(
        Box::new(RmsVad::default()),
        Box::new(ScriptedStt::new("a", "hello")),
        brain,
    );
    speak_one_turn(&rig).await;
    until(&mut rig, |e| {
        matches!(
            e,
            Event::State {
                state: AgentState::Thinking
            }
        )
    })
    .await;
    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    // The user speaks again over the pending reply.
    rig.send(&tone(48_000, 600.0, 0.5, 0.8), 96_000).await;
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
    // The reply is dropped once the speech qualifies (300 ms and words),
    // not at the first sound.
    until(&mut rig, |e| {
        matches!(
            e,
            Event::State {
                state: AgentState::Listening
            }
        )
    })
    .await;
    settle().await;
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    assert_eq!(asked.lock().unwrap().len(), 1);
    rig.stop.notify_one();
}

#[tokio::test]
async fn a_cough_while_the_reply_is_thinking_does_not_drop_it() {
    let brain = ScriptedBrain {
        hang: true,
        ..Default::default()
    };
    let dropped = brain.dropped.clone();
    let mut rig = rig_full(
        Box::new(RmsVad::default()),
        Box::new(ScriptedStt::new("a", "hello")),
        brain,
    );
    speak_one_turn(&rig).await;
    until(&mut rig, |e| {
        matches!(
            e,
            Event::State {
                state: AgentState::Thinking
            }
        )
    })
    .await;
    // 0.2 s of loud noise, then silence: speech, but never a turn.
    let mut cough = tone(48_000, 600.0, 0.5, 0.2);
    cough.extend(noise(7, 0.001, 48_000 * 6 / 10));
    rig.send(&cough, 96_000).await;
    let seen = until(&mut rig, |e| {
        matches!(
            e,
            Event::Speech {
                phase: SpeechPhase::End,
                ..
            }
        )
    })
    .await;
    settle().await;
    settle().await;
    assert!(
        !seen.iter().any(|e| matches!(
            e,
            Event::State {
                state: AgentState::Listening
            }
        )),
        "{seen:?}"
    );
    assert_eq!(dropped.load(Ordering::SeqCst), 0, "the reply was dropped");
    // Qualified speech (a turn with words) over the same reply cuts it.
    rig.send(&utterance(), 200_000).await;
    until(&mut rig, |e| {
        matches!(
            e,
            Event::State {
                state: AgentState::Listening
            }
        )
    })
    .await;
    settle().await;
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    rig.stop.notify_one();
}
