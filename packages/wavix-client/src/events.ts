/** What the agent is doing, from the user's side. */
export type AgentState = "listening" | "thinking" | "speaking";

/** Messages on the `events` track. Mirrors `wavix-proto`'s `Event`. */
export type WavixEvent =
  | { type: "ping"; id: number; t: number }
  | { type: "pong"; id: number; t: number }
  | { type: "state"; state: AgentState }
  /** `speaker` (`u-…`) is there when the run tells speakers apart. */
  | {
      type: "transcript";
      kind: "partial" | "final";
      turn: number;
      text: string;
      speaker?: string;
    }
  | { type: "reply"; turn: number; sentence: number; text: string }
  | { type: "interrupted"; groupId: number; playedMs: number }
  | { type: "latency"; turn: number; stages: Record<string, number> }
  | { type: "error"; code: string }
  /** `turn` is true on an `end` long enough to be a turn; `ms` is the speech heard. */
  | { type: "speech"; phase: "start" | "end"; ms: number; turn: boolean }
  /**
   * Only in a session started with a natural voice. `natural` says whether the
   * next sentence is asked of it, `characters` what it was sent so far;
   * `reason` (`stopped`, `refused` or `unavailable`) says why it is off.
   */
  | { type: "voice"; natural: boolean; characters: number; reason?: string };

type Fields = Record<string, unknown>;

const num = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);
const int = (v: unknown): v is number => num(v) && Number.isInteger(v) && v >= 0;
const str = (v: unknown): v is string => typeof v === "string";

function stages(value: unknown): Record<string, number> | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
  const out: Record<string, number> = {};
  for (const [name, ms] of Object.entries(value)) {
    if (!int(ms)) return undefined;
    out[name] = ms;
  }
  return out;
}

/**
 * Narrows an unknown JSON value read from the wire; returns undefined when it
 * is not an event of the schema. Keys are rebuilt in the schema's order, so
 * `JSON.stringify(parseEvent(x))` equals the Rust side's serialisation.
 */
export function parseEvent(value: unknown): WavixEvent | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const v = value as Fields;
  switch (v.type) {
    case "ping":
    case "pong":
      return int(v.id) && num(v.t) ? { type: v.type, id: v.id, t: v.t } : undefined;
    case "state":
      return v.state === "listening" || v.state === "thinking" || v.state === "speaking"
        ? { type: "state", state: v.state }
        : undefined;
    case "transcript":
      return (v.kind === "partial" || v.kind === "final") &&
        int(v.turn) &&
        str(v.text) &&
        (v.speaker === undefined || str(v.speaker))
        ? {
            type: "transcript",
            kind: v.kind,
            turn: v.turn,
            text: v.text,
            ...(v.speaker === undefined ? {} : { speaker: v.speaker }),
          }
        : undefined;
    case "reply":
      return int(v.turn) && int(v.sentence) && str(v.text)
        ? { type: "reply", turn: v.turn, sentence: v.sentence, text: v.text }
        : undefined;
    case "interrupted":
      return int(v.groupId) && int(v.playedMs)
        ? { type: "interrupted", groupId: v.groupId, playedMs: v.playedMs }
        : undefined;
    case "latency": {
      const parsed = stages(v.stages);
      return int(v.turn) && parsed ? { type: "latency", turn: v.turn, stages: parsed } : undefined;
    }
    case "error":
      return str(v.code) ? { type: "error", code: v.code } : undefined;
    case "speech":
      return (v.phase === "start" || v.phase === "end") && int(v.ms) && typeof v.turn === "boolean"
        ? { type: "speech", phase: v.phase, ms: v.ms, turn: v.turn }
        : undefined;
    case "voice":
      return typeof v.natural === "boolean" &&
        int(v.characters) &&
        (v.reason === undefined || str(v.reason))
        ? {
            type: "voice",
            natural: v.natural,
            characters: v.characters,
            ...(v.reason === undefined ? {} : { reason: v.reason }),
          }
        : undefined;
    default:
      return undefined;
  }
}
