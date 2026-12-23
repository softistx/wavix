---
"@softistx/wavix-server": minor
---

Voice runs can hear a room and answer by name. `BrainRequest` gains `speaker`
(required, sent by the agent on every turn), `addressed` and `context`;
`brainRequestProblem` checks them and `createFakeBrain` records them. New
`VoiceSessionStart` type for the start body, with `listen`, `address`,
`contextUtterances` and `sink`. A brain handler or test that builds a
`BrainRequest` by hand must add `speaker`.
