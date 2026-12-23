# 0009. Transcribe-only sessions and the transcript sink

- Status: accepted (2026-12-22)

## Context

An application wants a room taken down: live captions, or the notes of a
class. The agent already hears, detects turns and transcribes, but a voice
session serves one user, answers, and publishes its voice. Nothing of that is
wanted, and the application needs the text of every speaker.

## Decision

- **A mode of the same `POST /sessions`**: `mode: "transcribe"` with `listen`,
  `sink` and `language`. Without `mode`, a request is a voice session as before.
- **It publishes nothing.** Its token carries `subs` and an empty `pubs`.
- **One detector and one speech-to-text per speaker**, at most 16, so two
  people talking at once stay two texts. The next ones wait for a place.
- **A separate cap** (`--max-transcribe-sessions`, 2), so captions never take
  the slots of the voice sessions, nor the reverse.
- **Sinks are operator configuration**, keyed by name, with the brain's rules:
  a bearer from a file, plain `http` only to loopback or a listed host, no
  redirect. A request cannot choose a URL.
- **Final segments only**, posted in order, retried, numbered within the
  session so the sink can store each once.

## Consequences

- A transcribe session costs one speech-to-text stream per speaker: the host
  is sized for speakers, not sessions.
- Voice and transcribe sessions share that model, so heavy transcription can
  delay a voice reply. A second agent keeps them apart.
- A transcribe id carries a random part: it does not come back after a
  restart, so `(session, segment)` stays a safe key.
- A sink that stays down loses segments after the retries; they are counted,
  not stored. The agent keeps no transcript.
- The application tells its users they are being transcribed: the agent joins
  no roster and publishes nothing they could see.

## Alternatives considered

- **A voice session with a silent brain**: hears one user only, and holds a
  text-to-speech voice for nothing.
- **Publishing the text on a track of the room**: every listener would read it,
  and the application, which decides who may, would not get it.
- **A stream or WebSocket to the application**: the application would hold a
  connection per session; a POST per segment fits any HTTP server.

## When to revisit

- A need for partial texts as people speak.
- Rooms with more than 16 speakers at once.
