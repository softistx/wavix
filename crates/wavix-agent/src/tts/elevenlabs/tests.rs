use std::time::Duration;

use super::fake::{Answer, Fake, KEY, pcm};
use super::*;

async fn all(mut stream: SpeechStream) -> (usize, Option<Failure>) {
    let mut samples = 0;
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(chunk) => samples += chunk.len(),
            Err(failure) => return (samples, Some(failure)),
        }
    }
    (samples, None)
}

#[tokio::test]
async fn only_the_text_the_model_and_the_language_are_sent() {
    // An odd split: half a sample is carried to the next chunk.
    let bytes = pcm(2_000);
    let fake = Fake::start(vec![Answer::Audio(vec![
        bytes[..1_001].to_vec(),
        bytes[1_001..].to_vec(),
    ])])
    .await;
    let voice = fake.service().voice("Ab12", None, Language::Fr);
    assert_eq!(voice.sample_rate(), 24_000);
    let (samples, failure) = all(voice.stream("Bonjour.").unwrap()).await;
    assert_eq!((samples, failure), (2_000, None));
    let requests = fake.seen.requests.lock().unwrap();
    let (head, body) = &requests[0];
    assert!(
        head.starts_with("POST /v1/text-to-speech/Ab12/stream?output_format=pcm_24000 HTTP/1.1")
    );
    assert!(head.contains(&format!("xi-api-key: {KEY}")));
    assert_eq!(
        *body,
        serde_json::json!({
            "text": "Bonjour.",
            "model_id": "eleven_flash_v2_5",
            "language_code": "fr",
        })
    );
}

#[tokio::test]
async fn synthesize_gathers_the_stream_from_a_blocking_thread() {
    let fake = Fake::start(vec![Answer::Audio(vec![pcm(960)])]).await;
    let voice = fake.service().voice("v", Some("other"), Language::En);
    let samples = tokio::task::spawn_blocking(move || voice.synthesize("Hi."))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(samples.len(), 960);
    let requests = fake.seen.requests.lock().unwrap();
    assert!(requests[0].1.get("language_code").is_none());
}

#[tokio::test]
async fn each_answer_is_lasting_or_transient_and_says_nothing_of_the_provider() {
    let echo = |code: &str| {
        serde_json::json!({ "detail": { "code": code, "message": format!("bad {KEY}") } })
            .to_string()
    };
    let cases = [
        (Answer::Refuse(401, echo("invalid_api_key")), true),
        (Answer::Refuse(401, echo("quota_exceeded")), true),
        (Answer::Refuse(402, echo("insufficient_credits")), true),
        (Answer::Refuse(403, echo("subscription_required")), true),
        (Answer::Refuse(404, echo("voice_not_found")), true),
        (Answer::Refuse(400, echo("unsupported_model")), true),
        (
            Answer::Refuse(429, echo("daily_generation_limit_reached")),
            true,
        ),
        (Answer::Refuse(429, echo("rate_limit_exceeded")), false),
        (Answer::Refuse(400, echo("invalid_text")), false),
        (Answer::Refuse(503, "nonsense".into()), false),
        (Answer::Silent, false),
        (Answer::Audio(Vec::new()), false),
        (Answer::Cut(pcm(960)), false),
        (Answer::Stall(pcm(960)), false),
    ];
    let (answers, lasting): (Vec<_>, Vec<_>) = cases.into_iter().unzip();
    let fake = Fake::start(answers).await;
    let voice = fake.service().voice("v", None, Language::En);
    for (i, expected) in lasting.into_iter().enumerate() {
        let (_, failure) = all(voice.stream("Hello.").unwrap()).await;
        let failure = failure.unwrap_or_else(|| panic!("case {i} did not fail"));
        assert_eq!(failure.lasting, expected, "case {i}: {failure}");
        assert!(failure.sent, "case {i}");
        for said in [format!("{failure}"), format!("{failure:?}")] {
            assert!(!said.contains(KEY) && !said.contains("bad "), "{said}");
        }
    }
}

#[tokio::test]
async fn an_unreachable_provider_is_transient_and_got_nothing() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let service = Arc::new(
        ElevenLabs::new(
            KEY,
            &format!("http://127.0.0.1:{port}"),
            Duration::from_secs(1),
        )
        .unwrap(),
    );
    let voice = service.voice("v", None, Language::En);
    let (_, failure) = all(voice.stream("Hello.").unwrap()).await;
    let failure = failure.unwrap();
    assert!(!failure.lasting && !failure.sent, "{failure:?}");
}

#[test]
fn without_a_key_there_is_no_service() {
    assert!(ElevenLabs::from_env(&|_| None).unwrap().is_none());
    assert!(
        ElevenLabs::from_env(&|_| Some("  ".into()))
            .unwrap()
            .is_none()
    );
    let bad = ElevenLabs::from_env(&|_| Some("a\nsecret".into()));
    let said = format!("{:#}", bad.err().unwrap());
    assert!(!said.contains("secret"), "{said}");
}
