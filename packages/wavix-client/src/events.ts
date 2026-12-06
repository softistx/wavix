/** Messages on the `events` track. Mirrors `wavix-proto`'s `Event`. */
export type WavixEvent =
  | { type: "ping"; id: number; t: number }
  | { type: "pong"; id: number; t: number };

/** Narrows an unknown JSON value read from the wire; returns undefined when it is not one. */
export function parseEvent(value: unknown): WavixEvent | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const { type, id, t } = value as Record<string, unknown>;
  if ((type === "ping" || type === "pong") && typeof id === "number" && typeof t === "number") {
    return { type, id, t };
  }
  return undefined;
}
