import * as Moq from "@moq/net";
import { LocalBroadcast } from "./local";
import { RemoteBroadcast } from "./remote";

export interface ConnectOptions {
  /** The relay's https URL. */
  url: string;
  /** Hex SHA-256 of a self-signed relay certificate (dev mode only). */
  certificateFingerprint?: string;
  /**
   * A token minted by `@softistx/wavix-server`. The relay checks it once, at
   * session setup; it is sent as the `jwt` query parameter of `url`, whose
   * path must be the token's `wavix/<app>/<room>`.
   */
  token?: string;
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

  private constructor(
    connection: Moq.Connection.Established,
    publishOrigin: Moq.Origin.Producer,
    consumeOrigin: Moq.Origin.Producer,
  ) {
    this.#connection = connection;
    this.#publishOrigin = publishOrigin;
    this.#consumeOrigin = consumeOrigin;
  }

  static async connect(options: ConnectOptions): Promise<Session> {
    const publishOrigin = new Moq.Origin.Producer();
    const consumeOrigin = new Moq.Origin.Producer();
    const fingerprint = options.certificateFingerprint;
    const url = new URL(options.url);
    if (options.token) url.searchParams.set("jwt", options.token);
    const connection = await Moq.Connection.connect({
      url,
      publish: publishOrigin.consume(),
      consume: consumeOrigin,
      ...(fingerprint
        ? {
            webtransport: {
              serverCertificateHashes: [{ algorithm: "sha-256", value: hexToBytes(fingerprint) }],
            },
          }
        : {}),
    });
    return new Session(connection, publishOrigin, consumeOrigin);
  }

  /** The transport in use (`webtransport` or `websocket`). */
  get transport(): string {
    return this.#connection.transport;
  }

  /** Announces a broadcast at `path` and returns its writer. */
  publish(path: string): LocalBroadcast {
    return new LocalBroadcast(this.#publishOrigin.createBroadcast(Moq.Path.from(path)));
  }

  /** Waits for the broadcast at `path` to be announced and returns its reader. */
  async subscribe(path: string, signal?: AbortSignal): Promise<RemoteBroadcast> {
    const request = this.#consumeOrigin.request(Moq.Path.from(path));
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
