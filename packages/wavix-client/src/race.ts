/**
 * The WebTransport / WebSocket race, as plain data so it can be tested without
 * a browser. `@moq/net` runs the race; Wavix decides its inputs.
 */

/** The owner's choice: WebSocket starts 1.5 s after WebTransport (the library's default is 500 ms). */
export const WEBSOCKET_DELAY_MS = 1500;

export type TransportName = "webtransport" | "websocket";

/**
 * Why a session is not on WebTransport.
 * - `unsupported`: the browser has no WebTransport.
 * - `remembered`: the WebSocket won the last race for this relay, so it started at once.
 * - `slow`: WebTransport had not connected after the delay (UDP blocked or slow) and the WebSocket won.
 */
export type FallbackReason = "unsupported" | "remembered" | "slow";

/** One token per transport; see `mintForTransports` in `@softistx/wavix-server`. */
export interface TransportTokens {
  webtransport: string;
  websocket: string;
}

export interface TransportInfo {
  /** The transport that connected first and carries the session. */
  transport: TransportName;
  /** Set when `transport` is `websocket`. A caller counts it as `fallback_total{reason}`. */
  fallbackReason?: FallbackReason;
  /** Milliseconds from `Session.connect` to the established session. */
  connectMs: number;
}

/** Relays (origin and path, never the token) where the WebSocket won the last race. */
export class RaceMemory {
  readonly #won = new Set<string>();

  static key(url: URL): string {
    return `${url.origin}${url.pathname}`;
  }

  websocketWon(url: URL): boolean {
    return this.#won.has(RaceMemory.key(url));
  }

  remember(url: URL, transport: TransportName): void {
    if (transport === "websocket") this.#won.add(RaceMemory.key(url));
    else this.#won.delete(RaceMemory.key(url));
  }
}

/** `https` maps to `wss` and `http` to `ws`, as the library does. */
export function websocketUrl(url: URL): URL {
  const out = new URL(url);
  out.protocol = url.protocol === "http:" ? "ws:" : "wss:";
  return out;
}

function withToken(url: URL, token: string | undefined): URL {
  const out = new URL(url);
  if (token) out.searchParams.set("jwt", token);
  return out;
}

export interface RacePlan {
  /** URL for WebTransport, carrying its own token. */
  url: URL;
  websocket: { enabled: boolean; url: URL; delay: number };
  /** What a WebSocket win would be called, decided before the race. */
  reasonIfWebsocket: FallbackReason;
}

export interface PlanInput {
  url: URL;
  token?: string | TransportTokens | undefined;
  webTransportSupported: boolean;
  memory: RaceMemory;
}

/**
 * A bare token string is single use, so it goes to one transport only: the
 * WebSocket when WebTransport is missing, else WebTransport with no fallback.
 * A `TransportTokens` pair feeds both sides of the race.
 */
export function planRace({ url, token, webTransportSupported, memory }: PlanInput): RacePlan {
  const pair = typeof token === "object" ? token : undefined;
  const single = typeof token === "string" ? token : undefined;
  const wtToken = pair ? pair.webtransport : single;
  const wsToken = pair ? pair.websocket : single;
  const remembered = memory.websocketWon(url);
  return {
    url: withToken(url, wtToken),
    websocket: {
      // One token must never be dialed twice: without a pair, WebSocket runs only when it is the sole transport.
      enabled: !single || !webTransportSupported,
      url: withToken(websocketUrl(url), wsToken),
      delay: remembered ? 0 : WEBSOCKET_DELAY_MS,
    },
    reasonIfWebsocket: !webTransportSupported ? "unsupported" : remembered ? "remembered" : "slow",
  };
}
