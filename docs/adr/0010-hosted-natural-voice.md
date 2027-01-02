# 0010. An optional hosted voice, with the local one behind it

## Context

[ADR 0005](0005-models-behind-ports.md) runs speech models in the agent, on CPU.
Some applications want a more natural voice than those give, and accept paying a
provider and sending it the reply text.

## Decision

- The text-to-speech port gains an optional streaming method. The first hosted
  engine is ElevenLabs.
- It is chosen per session (`naturalVoice` in the start request); the key is the
  agent's, from its environment.
- The local voice of the language stays the default and speaks every sentence
  the provider does not.
- The application meters the use: the session reports the characters sent and
  accepts an order to stop.

## Consequences

The reply text of such a session leaves the machine; the user's audio and
transcript do not. The agent needs egress to the provider. The models of
ADR 0005 are still required.
