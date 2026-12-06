# Roadmap

Phrased as what an application gets. No dates; milestones land on `develop`
through their integration branch (`feat/v0`, `feat/v1`, …).

## Now

Nothing in progress.

## Next

### v1: one-to-one calls between people

Two users call each other: ringing, accept and decline, peer-to-peer WebRTC
when possible and the relay otherwise, call state hooks for React.

## Later

### v2: group rooms and video

Rooms with several people and agents, active-speaker detection, video with
scalable layers (SVC) so each viewer gets the quality its link carries, and
screen sharing.

### v3: end-to-end encryption

Media the relay forwards but cannot read, with keys exchanged between the
participants; the agent joins only as an explicit participant.

### Further ideas (not committed)

- A semantic end-of-turn model, to answer sooner without cutting users off.
- A native streaming speech-to-text model when a good French one exists.
- The IETF `moq-transport` dialect once it stabilizes.
- A thin Claude Code plugin once two applications use Wavix.

## Shipped

- **0.1.0: voice agent over MoQ** — an application lets a signed-in user hold a
  live spoken conversation with an AI persona, in the browser:
  - a relay you run yourself on one small VPS (UDP 443, its own TLS), with an
    automatic WebSocket fallback where UDP or WebTransport is missing;
  - short-lived Ed25519 tokens minted by your API with `@softistx/wavix-server`,
    checked by the relay without calling you;
  - a voice agent that hears the user (VAD, streaming speech to text), asks your
    API what to say through a simple HTTP + SSE "brain" endpoint, and answers in
    speech, sentence by sentence;
  - interruptions: the user can talk over the agent and it stops at once. A
    cough, or speech with no words, does not cut the reply; only speech that
    lasts 300 ms and yields words does, and the browser silences exactly the
    cut reply's audio;
  - first audio within about 800 ms of the user's last word (your model's first
    token aside), with per-stage latency figures;
  - `@softistx/wavix-client` and `@softistx/wavix-react` for the browser (hooks
    for the session state, the transcript, mute and the audio levels, ready for
    your own UI components); swappable speech models (French and English by
    default).
