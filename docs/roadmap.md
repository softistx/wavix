# Roadmap

Phrased as what an application gets. No dates; milestones land on `develop`
through their integration branch (`feat/v0`, `feat/v1`, …).

## Now

### Rooms for classes: presence, closing sessions, one-to-many, screen share

An application running a class gets, in steps:

- **Presence** (shipped on the integration branch): the relay posts a signed
  `session.opened` and `session.closed` to the application, which verifies them
  with `verifyRelayEvent` ([guide](guide/session-events.md)).
- **Closing a person's sessions from the application** (in progress on the
  integration branch): `closeParticipant` in `@softistx/wavix-server` ends every
  live session of a participant in a room, and the relay reports each as
  `CLOSED` ([guide](guide/session-events.md#closing-a-participants-sessions),
  [ADR 0008](adr/0008-close-a-participants-sessions.md)).
- **One-to-many rooms** (in progress on the integration branch): `mintRoomTokens`
  gives listen-only and publishing grants, `RoomCall` and `useRoom` subscribe to
  a dynamic set of broadcasts, publish on demand and report levels and the
  active speaker; a load test records what 250 listeners cost
  ([guide](guide/large-rooms.md)). Later: a relay-side listing of a room's
  broadcasts, so a client does not need the application's roster.
- **Screen share** (in progress on the integration branch): a publisher shares a
  screen as its own broadcast `u-<me>-screen`, light by default (5 fps,
  800 kbit/s, up to 1080p); `RoomCall.startScreenShare`, `useRoom` with
  `startScreenShare`, `stopScreenShare`, `sharing`, `screens` and `screenRef`,
  and `screen: true` in `mintRoomTokens` ([guide](guide/large-rooms.md#sharing-a-screen)).

### Transcripts of a room

An application gets the text of what each person in a room says, posted to an
endpoint of its own, with no voice agent speaking: `mode: "transcribe"` on the
agent, and `TranscriptSegment`, `transcriptSegmentProblem` and
`createFakeTranscriber` in `@softistx/wavix-server`
([ADR 0009](adr/0009-transcribe-only-sessions.md)). Later: partial texts while
someone is still speaking.

### A voice agent that answers by name

One agent in a room of several people hears everyone, stays silent, and answers
when a participant calls it by name, knowing who asked and, if wanted, what was
said before: `listen`, `address` and `contextUtterances` on a voice run
([agent's README](../crates/wavix-agent/README.md#voice-sessions-in-a-room)).
Later: a reply in the language each turn was spoken in.

### A natural voice

A voice run may ask for a hosted voice; the local one takes over when the
provider fails, and the application can read the characters sent and stop it
([ADR 0010](adr/0010-hosted-natural-voice.md), #93).

## Next

### Peer-to-peer media for calls

Calls between two people try a direct WebRTC path first and fall back to the
relay, so media skips the relay when the network allows it. A receiver can ask
the sender for a key frame, so a picture recovers at once after a loss instead
of waiting for the next one (every 2 s today).

## Later

### v2: group rooms and group video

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

- **Screen share in a call** — either person of a one-to-one call shares their
  screen with `useCall` (`startScreenShare`, `stopScreenShare`, `sharing`,
  `screenError`, `remoteScreen`, `remoteScreenRef`) or `PeerCall`, granted by
  `screen: true` in `mintCallTokens`, beside the microphone and the camera
  ([guide](guide/calls-between-people.md#sharing-a-screen)).
- **Camera in a room** — a member of a room publishes their camera with
  `useRoom` (`startCamera`, `stopCamera`, `toggleCamera`, `cameraOn`,
  `localPreview`, `cameraError`) or `RoomCall.startCamera` / `stopCamera`, on the
  microphone's broadcast, with or without a microphone, beside a screen share. It
  survives reconnects, stops on leave, unmount and a lost publish grant, and
  listeners read it through `cameras` / `videoRef` unchanged
  ([guide](guide/large-rooms.md#publishing-a-camera)).
- **v1 (0.2.0, 0.3.0): one-to-one calls between people** — an application lets
  two signed-in users talk, with or without video, all media through the relay:
  - `mintCallTokens` and `callRoom` in `@softistx/wavix-server`: one call to
    mint a person's two single-use tokens (WebTransport and WebSocket), each
    person allowed to publish only their own broadcast and to listen only to the
    other's;
  - `PeerCall` in `@softistx/wavix-client`: the media session of a call, with
    automatic reconnection and the same WebSocket fallback as the voice agent;
  - `useCall` in `@softistx/wavix-react`: call state, mute, microphone and
    remote levels, reconnect with fresh credentials, and the camera
    (`toggleCamera`, a self-view stream, the other person's picture on a
    canvas);
  - one-to-one video over WebCodecs (VP8, H.264 where VP8 cannot be encoded),
    carried by the relay, up to 720p; a camera that fails or is refused leaves
    the call as an audio call;
  - signalling (ringing, accept, decline, hang-up) stays in your application;
    see [Calls between people](guide/calls-between-people.md) and
    [ADR 0006](adr/0006-one-to-one-call-media-through-the-relay.md).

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
