---
"@softistx/wavix-react": minor
---

New package: `VoiceSessionProvider`, `useVoiceSession` (state, transcript and reply text, mute, end, reconnect with a fresh token) and `useAudioLevel` (a normalised 0..1 level at animation-frame rate), over a `VoiceClient` seam that a fake can replace in tests.
