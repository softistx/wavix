use super::*;

const SENTENCES: &str = "Alpha beta gamma delta epsilon. \
    Zeta eta theta iota kappa lambda. Mu nu xi omicron pi.";

/// A session mid-reply: the user's first turn is answered by three
/// sentences of about 1.0, 1.1 and 0.6 s, paced like the real agent.
async fn speaking_rig() -> (Rig, mpsc::Receiver<AudioOut>, ScriptedBrain) {
    let brain = ScriptedBrain {
        events: vec![BrainEvent::Delta(SENTENCES.into()), BrainEvent::Done],
        ..Default::default()
    };
    let voice: Arc<dyn TextToSpeech> = Arc::new(crate::testing::FakeTts {
        language: Language::En,
        rate: 24_000,
    });
    let (mut rig, audio) = rig_paced(
        Box::new(RmsVad::default()),
        Box::new(ScriptedStt::new("hel", "hello")),
        brain.clone(),
        Some(voice),
        Duration::from_millis(120),
    );
    speak_one_turn(&rig).await;
    until(&mut rig, |e| {
        matches!(
            e,
            Event::State {
                state: AgentState::Speaking
            }
        )
    })
    .await;
    (rig, audio, brain)
}

#[tokio::test]
async fn real_speech_over_the_voice_interrupts_it_and_the_brain_hears_what_was_played() {
    let (mut rig, mut audio, brain) = speaking_rig().await;
    // About 1.6 s into the reply: the first sentence is over, the second
    // is half played.
    tokio::time::sleep(Duration::from_millis(1_600)).await;
    rig.send(&utterance(), 200_000).await;
    let seen = until(&mut rig, |e| matches!(e, Event::Interrupted { .. })).await;
    let Some(Event::Interrupted {
        group_id,
        played_ms,
    }) = seen.last().cloned()
    else {
        unreachable!()
    };
    assert_eq!(group_id, 1);
    assert!((1_450..=2_200).contains(&played_ms), "{played_ms}");
    assert_eq!(
        rig.next().await,
        Event::State {
            state: AgentState::Listening
        }
    );
    assert_eq!(rig.metrics.barge_ins(), 1);
    // The group is ended and nothing more of it is sent: the full reply
    // is 2.7 s, 135 frames.
    settle().await;
    let mut objects = 0;
    let mut ended = false;
    while let Ok(out) = audio.try_recv() {
        match out {
            AudioOut::Object { group: 1, .. } => objects += 1,
            AudioOut::End { group: 1 } => ended = true,
            _ => {}
        }
    }
    assert!(ended, "the group is ended");
    assert!((70..=125).contains(&objects), "{objects} frames of 135");
    // The user's next turn reaches the brain with what was heard: the
    // first sentence, and the second cut at a word.
    let seen = until(&mut rig, |e| matches!(e, Event::Reply { .. })).await;
    assert!(
        seen.iter().any(|e| matches!(
            e,
            Event::Transcript {
                kind: TranscriptKind::Final,
                ..
            }
        )),
        "{seen:?}"
    );
    let asked = brain.asked.lock().unwrap();
    assert_eq!(asked.len(), 2);
    let said = asked[1].interrupted.clone().expect("interrupted");
    assert_eq!(said.turn, 1);
    assert!(
        said.heard_text
            .starts_with("Alpha beta gamma delta epsilon."),
        "{}",
        said.heard_text
    );
    assert!(!said.heard_text.contains("lambda"), "{}", said.heard_text);
    assert!(!said.heard_text.contains("Mu"), "{}", said.heard_text);
    assert!(asked[0].interrupted.is_none());
    drop(asked);
    rig.stop.notify_one();
}

#[tokio::test]
async fn speech_a_pause_and_speech_again_over_the_voice_is_one_barge_in() {
    let (mut rig, _audio, brain) = speaking_rig().await;
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    // Speech, a pause that ends the first stretch, speech again, all
    // before the first final can be answered: the voice is cut once.
    let mut pcm = tone(48_000, 600.0, 0.5, 0.7);
    pcm.extend(noise(7, 0.001, 48_000 * 25 / 100));
    pcm.extend(tone(48_000, 600.0, 0.5, 0.7));
    pcm.extend(noise(9, 0.001, 48_000 * 6 / 10));
    rig.send(&pcm, 200_000).await;
    let seen = until(&mut rig, |e| matches!(e, Event::Interrupted { .. })).await;
    assert!(matches!(
        seen.last(),
        Some(Event::Interrupted { group_id: 1, .. })
    ));
    until(&mut rig, |e| matches!(e, Event::Reply { .. })).await;
    assert_eq!(rig.metrics.barge_ins(), 1);
    let asked = brain.asked.lock().unwrap();
    assert!(asked.len() >= 2);
    assert!(asked[1].interrupted.is_some(), "the brain is told");
    assert_eq!(
        rig.metrics.late_finals(),
        1,
        "the cut came from the first turn's final, after the second stretch began"
    );
    drop(asked);
    rig.stop.notify_one();
}

#[tokio::test]
async fn a_cough_over_the_voice_is_ignored() {
    let (mut rig, mut audio, brain) = speaking_rig().await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    // 0.2 s of noise loud enough for the detector, then silence.
    let mut cough = tone(48_000, 600.0, 0.5, 0.2);
    cough.extend(noise(7, 0.001, 48_000 * 6 / 10));
    rig.send(&cough, 200_000).await;
    // The reply goes on to its end: no `interrupted`, listening after.
    let seen = until(&mut rig, |e| {
        matches!(
            e,
            Event::State {
                state: AgentState::Listening
            }
        )
    })
    .await;
    assert!(
        !seen.iter().any(|e| matches!(e, Event::Interrupted { .. })),
        "{seen:?}"
    );
    assert_eq!(rig.metrics.barge_ins(), 0);
    let mut objects = 0;
    while let Ok(out) = audio.try_recv() {
        if matches!(out, AudioOut::Object { .. }) {
            objects += 1;
        }
    }
    assert!(objects >= 130, "{objects} of 135 frames");
    assert_eq!(brain.asked.lock().unwrap().len(), 1, "a cough is no turn");
    rig.stop.notify_one();
}

#[tokio::test]
async fn speech_over_the_voice_with_no_words_is_not_a_barge_in() {
    let brain = ScriptedBrain {
        events: vec![BrainEvent::Delta(SENTENCES.into()), BrainEvent::Done],
        ..Default::default()
    };
    let voice: Arc<dyn TextToSpeech> = Arc::new(crate::testing::FakeTts {
        language: Language::En,
        rate: 24_000,
    });
    // The first turn has words; the second one (a hum) never does, so
    // the speech to text never produces a partial for it.
    struct Hum(u32);
    impl SpeechToText for Hum {
        fn push(&mut self, samples: &[f32]) -> anyhow::Result<Option<String>> {
            Ok((self.0 == 1 && samples.len() > 100).then(|| "x".to_string()))
        }
        fn finish(&mut self) -> anyhow::Result<String> {
            self.0 += 1;
            Ok(if self.0 == 2 { "hello" } else { "" }.to_string())
        }
        fn reset(&mut self) {}
    }
    let (mut rig, _audio) = rig_paced(
        Box::new(RmsVad::default()),
        Box::new(Hum(1)),
        brain,
        Some(voice),
        Duration::from_millis(120),
    );
    speak_one_turn(&rig).await;
    until(&mut rig, |e| {
        matches!(
            e,
            Event::State {
                state: AgentState::Speaking
            }
        )
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    rig.send(&tone(48_000, 600.0, 0.5, 0.8), 200_000).await;
    let seen = until(&mut rig, |e| {
        matches!(
            e,
            Event::State {
                state: AgentState::Listening
            }
        )
    })
    .await;
    assert!(
        !seen.iter().any(|e| matches!(e, Event::Interrupted { .. })),
        "{seen:?}"
    );
    rig.stop.notify_one();
}

#[tokio::test]
async fn speaking_over_the_thinking_brain_tells_the_next_request() {
    let brain = ScriptedBrain {
        hang: true,
        ..Default::default()
    };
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
    rig.send(&utterance(), 96_000).await;
    until(&mut rig, |e| {
        matches!(
            e,
            Event::Transcript {
                kind: TranscriptKind::Final,
                turn: 2,
                ..
            }
        )
    })
    .await;
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 2);
    let said = asked[1].interrupted.clone().expect("interrupted");
    assert_eq!((said.turn, said.heard_text.as_str()), (1, ""));
    assert_eq!(rig.metrics.barge_ins(), 0, "nothing was heard to cut");
    drop(asked);
    rig.stop.notify_one();
}
