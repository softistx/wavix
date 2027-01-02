/**
 * The body of `POST /sessions` on the Wavix agent for a voice run. The token
 * publishes `agent` and subscribes to the user, the listed users, or `*` for
 * `listen: "all"`.
 */

/** When an utterance counts as said to the agent. */
export interface VoiceAddress {
  /** 1 to 4 names of 2 to 40 characters, looked for in the first 4 words. */
  names: string[];
  /** How long after a reply its speaker may go on without a name; 0 to 30000. */
  followUpMs?: number;
}

/**
 * A hosted voice for the session's replies (ElevenLabs), 1 to 64 ASCII
 * letters, digits, `-` or `_` each. The agent holds the provider's key.
 */
export interface NaturalVoice {
  voiceId: string;
  /** The provider's low-latency model when left out. */
  modelId?: string;
}

/** Exactly one of `user` and `listen`. */
export type VoiceSessionEar =
  { user: string; listen?: never } | { listen: "all" | string[]; user?: never };

export type VoiceSessionStart = VoiceSessionEar & {
  mode?: "voice";
  token: string;
  relay: string;
  room: string;
  /** The brain's name, as configured on the agent. */
  brain: string;
  language: string;
  address?: VoiceAddress;
  /** How many earlier utterances each brain request carries; 0 to 20. */
  contextUtterances?: number;
  /** A sink's name: every final utterance is posted there too. */
  sink?: string;
  /** Without it, the replies are spoken by the agent's local voice. */
  naturalVoice?: NaturalVoice;
};
