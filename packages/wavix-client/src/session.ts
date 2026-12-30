import * as Moq from "@moq/net";
import { LocalBroadcast } from "./local";
import {
  type FallbackReason,
  planRace,
  RaceMemory,
  type TransportInfo,
  type TransportName,
  type TransportTokens,
} from "./race";
import { RemoteBroadcast } from "./remote";
import { StatsGuard } from "./stats-guard";

const memory = new RaceMemory();
const statsGuard = new StatsGuard();

export interface ConnectOptions {
  /** The relay's https URL. */
  url: string;
  /** Hex SHA-256 of a self-signed relay certificate (dev mode only). */
  certificateFingerprint?: string;
  /**
   * What `@softistx/wavix-server` minted. The relay checks it once, at session
   * setup and admits each `jti` once; it is sent as the `jwt` query parameter
   * of `url`, whose path must be the token's `wavix/<app>/<room>`.
   *
   * Pass the pair from `mintForTransports` so the WebTransport and the
   * WebSocket of the race each carry their own `jti`. A single string feeds
   * one transport only (the WebSocket fallback is then off, unless the browser
   * has no WebTransport).
   */
  token?: string | TransportTokens;
  /** Called once with the transport that won the race and how long it took. */
  onTransport?: (info: TransportInfo) => void;
}

function hexToBytes(hex: string): Uint8Array<ArrayBuffer> {
  const clean = hex.replace(/[^0-9a-f]/gi, "");
  const out = new Uint8Array(clean.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = Number.parseInt(clean.slice(i * 2, i * 2 + 2), 16);
  return out;
}

/** One connection to a relay: publishes local broadcasts and requests remote ones. */
export class Session {
  readonly #publishOrigin: Moq.Origin.Producer;
  readonly #consumeOrigin: Moq.Origin.Producer;
  readonly #connection: Moq.Connection.Established;
  readonly info: TransportInfo;

  private constructor(
    connection: Moq.Connection.Established,
    publishOrigin: Moq.Origin.Producer,
    consumeOrigin: Moq.Origin.Producer,
    info: TransportInfo,
  ) {
    this.info = info;
    this.#connection = connection;
    this.#publishOrigin = publishOrigin;
    this.#consumeOrigin = consumeOrigin;
  }

  static async connect(options: ConnectOptions): Promise<Session> {
    const publishOrigin = new Moq.Origin.Producer();
    const consumeOrigin = new Moq.Origin.Producer();
    const fingerprint = options.certificateFingerprint;
    const started = performance.now();
    const base = new URL(options.url);
    const plan = planRace({
      url: base,
      token: options.token,
      webTransportSupported: typeof WebTransport !== "undefined",
      memory,
    });
    const connection = await statsGuard.run(plan.url, () =>
      Moq.Connection.connect({
        url: plan.url,
        websocket: {
          enabled: plan.websocket.enabled,
          url: plan.websocket.url,
          delay: Moq.Time.Milli(plan.websocket.delay),
        },
        publish: publishOrigin.consume(),
        consume: consumeOrigin,
        ...(fingerprint
          ? {
              webtransport: {
                serverCertificateHashes: [{ algorithm: "sha-256", value: hexToBytes(fingerprint) }],
              },
            }
          : {}),
      }),
    );
    const transport: TransportName = connection.transport;
    memory.remember(base, transport);
    const info: TransportInfo = {
      transport,
      ...(transport === "websocket" ? { fallbackReason: plan.reasonIfWebsocket } : {}),
      connectMs: Math.round(performance.now() - started),
    };
    options.onTransport?.(info);
    return new Session(connection, publishOrigin, consumeOrigin, info);
  }

  /** Why the session is on the WebSocket; undefined on WebTransport. */
  get fallbackReason(): FallbackReason | undefined {
    return this.info.fallbackReason;
  }

  /**
   * Settles when the session ends: `null` for a clean close (this side or the
   * relay's), an `Error` when the relay closed it with a code or the transport
   * failed. Never rejects.
   */
  get closed(): Promise<Error | null> {
    return this.#connection.closed;
  }

  /** The transport in use (`webtransport` or `websocket`). */
  get transport(): string {
    return this.#connection.transport;
  }

  /** Announces a broadcast at `path` and returns its writer. */
  publish(path: string): LocalBroadcast {
    return new LocalBroadcast(this.#publishOrigin.createBroadcast(Moq.Path.from(path)));
  }

  /**
   * Waits for the broadcast at `path` to be announced and returns its reader.
   * It asks for a routed announcement (`announced: true`): without it the first
   * attached session may answer with a blind subscription, active before the
   * publisher has joined. Where discovery is unavailable the library falls
   * back to a blind subscription, so callers that must know the publisher is
   * there wait for its first catalog or frame too (`PeerCall.waitForPeer`).
   */
  async subscribe(path: string, signal?: AbortSignal): Promise<RemoteBroadcast> {
    const request = this.#consumeOrigin.request(Moq.Path.from(path), { announced: true });
    for (;;) {
      signal?.throwIfAborted();
      const active = request.active.peek();
      if (active) return new RemoteBroadcast(active, request);
      await request.active.changed();
    }
  }

  close(): void {
    this.#connection.close();
    this.#publishOrigin.close();
    this.#consumeOrigin.close();
  }
}
