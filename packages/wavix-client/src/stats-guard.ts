/**
 * Keeps `WebTransport.getStats()` out of a session's reach on Chromium.
 *
 * Chromium 161's renderer crashes (a null read on its main thread) just after
 * the relay ends a session on which `@moq/net` polls `getStats()`, which it does
 * every 100 ms while the relay asks for bandwidth probes (issue #74). Without
 * the method the crash is gone. Why is not established: polling it on a bare
 * WebTransport that the server closes does not crash. A transport without
 * `getStats` is one `@moq/net` already supports: it sends no probe report, as
 * on every Chromium that predates the method.
 */

/** The global scope, or a stand-in for it in tests. */
export interface TransportScope {
  WebTransport?: unknown;
  navigator?: { userAgent: string };
}

type TransportConstructor = new (url: string | URL, options?: unknown) => object;

/** `@moq/net` dials an `http` relay on `https`. */
function dialed(url: string | URL): string {
  const out = new URL(url);
  out.protocol = "https:";
  return out.href;
}

function crashesOnStats(scope: TransportScope): boolean {
  const Native = scope.WebTransport as { prototype?: object } | undefined;
  if (!Native?.prototype || !("getStats" in Native.prototype)) return false;
  return /Chrom(e|ium)\//.test(scope.navigator?.userAgent ?? "");
}

/** One per global scope: overlapping connects share its single wrapper. */
export class StatsGuard {
  readonly #scope: TransportScope;
  /** URLs being dialed now, with how many callers dial each. */
  readonly #dialing = new Map<string, number>();
  #uninstall: (() => void) | undefined;

  constructor(scope: TransportScope = globalThis as TransportScope) {
    this.#scope = scope;
  }

  /**
   * Runs `connect`, which dials `url`, and hides `getStats` on the WebTransport
   * it creates. `@moq/net` builds the transport itself, so the constructor is
   * wrapped while a connect runs; other URLs, and the prototype, are untouched.
   */
  async run<T>(url: URL, connect: () => Promise<T>): Promise<T> {
    if (!this.#uninstall && !crashesOnStats(this.#scope)) return connect();
    const key = dialed(url);
    this.#dialing.set(key, (this.#dialing.get(key) ?? 0) + 1);
    this.#uninstall ??= this.#install();
    try {
      return await connect();
    } finally {
      const left = (this.#dialing.get(key) ?? 1) - 1;
      if (left > 0) this.#dialing.set(key, left);
      else this.#dialing.delete(key);
      if (this.#dialing.size === 0) {
        this.#uninstall?.();
        this.#uninstall = undefined;
      }
    }
  }

  #install(): () => void {
    const scope = this.#scope;
    const dialing = this.#dialing;
    const Native = scope.WebTransport as TransportConstructor;
    const Guarded: TransportConstructor = new Proxy(Native, {
      construct(target, args: [string | URL, unknown?], newTarget) {
        const transport = Reflect.construct(
          target,
          args,
          newTarget === Guarded ? target : newTarget,
        );
        if (dialing.has(dialed(args[0]))) {
          Object.defineProperty(transport, "getStats", { value: undefined, configurable: true });
        }
        return transport;
      },
    });
    scope.WebTransport = Guarded;
    return () => {
      // Something else wrapped the constructor meanwhile: leave it, ours only passes through now.
      if (scope.WebTransport === Guarded) scope.WebTransport = Native;
    };
  }
}
