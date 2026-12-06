import type { WavixEvent } from "@softistx/wavix-client";
import type { VoiceTurn } from "./types";

type Parts = { sentences: Map<number, string> };

const empty = (turn: number): VoiceTurn => ({
  turn,
  user: "",
  userFinal: false,
  agent: "",
  interrupted: false,
});

/** Sentences of a reply, in order, joined as one text. */
function join(parts: Parts): string {
  return [...parts.sentences.entries()]
    .sort(([a], [b]) => a - b)
    .map(([, text]) => text.trim())
    .filter(Boolean)
    .join(" ");
}

/** Builds the conversation from the agent's `transcript`, `reply` and `interrupted` events. */
export class Conversation {
  #turns = new Map<number, VoiceTurn>();
  #replies = new Map<number, Parts>();
  #lastReply: number | undefined;
  snapshot: readonly VoiceTurn[] = [];

  /** Returns true when the event changed the conversation. */
  apply(event: WavixEvent): boolean {
    switch (event.type) {
      case "transcript": {
        const turn = this.#turns.get(event.turn) ?? empty(event.turn);
        this.#turns.set(event.turn, {
          ...turn,
          user: event.text,
          userFinal: event.kind === "final",
        });
        break;
      }
      case "reply": {
        const parts = this.#replies.get(event.turn) ?? { sentences: new Map() };
        parts.sentences.set(event.sentence, event.text);
        this.#replies.set(event.turn, parts);
        this.#lastReply = event.turn;
        const turn = this.#turns.get(event.turn) ?? empty(event.turn);
        this.#turns.set(event.turn, { ...turn, agent: join(parts) });
        break;
      }
      case "interrupted": {
        const last = this.#lastReply === undefined ? undefined : this.#turns.get(this.#lastReply);
        if (!last) return false;
        this.#turns.set(last.turn, { ...last, interrupted: true });
        break;
      }
      default:
        return false;
    }
    this.snapshot = [...this.#turns.values()].sort((a, b) => a.turn - b.turn);
    return true;
  }
}
