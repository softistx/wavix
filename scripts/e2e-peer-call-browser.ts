/**
 * Headless-Chromium run of a one-to-one call through a production-mode relay:
 * two people, each with their own token minted exactly as an app mints them
 * (`mintCallTokens`: `pubs: [u-<me>]`, `subs: [u-<peer>]`, root ""), each in
 * their own browser context running `Session.connect`, `PeerCall.join` and
 * `PeerCall.waitForPeer`. The call must go live on both sides and carry audio
 * frames both ways, on WebTransport and on the WebSocket fallback, whoever
 * joins first.
 *
 *   bun scripts/e2e-peer-call-browser.ts
 *
 * Needs: `cargo build -p wavix-relay` (or WAVIX_BIN pointing at a folder that
 * holds `wavix-relay`), and playwright-core with a Chromium (PLAYWRIGHT_CORE =
 * path to the package, CHROMIUM = path to the executable). The key is a
 * throwaway one in a temp folder. Set RUST_LOG (e.g. `moq_relay=debug`) to see
 * the relay's announces and subscribes. Never run in CI. Nothing it starts
 * outlives it.
 */
import { type ChildProcess, spawn } from "node:child_process";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createMinter, generateKeyFile, mintCallTokens } from "../packages/wavix-server/src";

const root = resolve(import.meta.dir, "..");
const bin = process.env.WAVIX_BIN ?? `${root}/target/debug`;
const playwrightCore = process.env.PLAYWRIGHT_CORE;
const chromium = process.env.CHROMIUM;
if (!playwrightCore || !chromium) {
  console.error("PLAYWRIGHT_CORE and CHROMIUM are required (see the header of this script)");
  process.exit(2);
}
const RELAY = "https://localhost:4443";
const QUIC = "https://127.0.0.1:4443";
const WEB = "http://127.0.0.1:4444";
const PAGE_PORT = 3200;
/** Runs only the cases whose name contains it, e.g. ONLY=controller. */
const only = process.env.ONLY;

const children: ChildProcess[] = [];
const dir = await mkdtemp(join(tmpdir(), "wavix-peer-e2e-"));

async function until<T>(
  what: string,
  seconds: number,
  check: () => Promise<T | undefined | false>,
): Promise<T> {
  const deadline = Date.now() + seconds * 1000;
  for (;;) {
    const found = await check().catch(() => undefined);
    if (found) return found;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await Bun.sleep(250);
  }
}

const built = await Bun.build({
  entrypoints: [join(import.meta.dir, "e2e-peer-call", "page.ts")],
  target: "browser",
  format: "esm",
  // The sources, not a possibly stale dist of the workspace package.
  plugins: [
    {
      name: "wavix-client-source",
      setup(build) {
        build.onResolve({ filter: /^@softistx\/wavix-client$/ }, () => ({
          path: join(root, "packages", "wavix-client", "src", "index.ts"),
        }));
      },
    },
  ],
});
if (!built.success) throw new Error(built.logs.join("\n"));
const bundle = await built.outputs[0]?.text();
const pageServer = Bun.serve({
  port: PAGE_PORT,
  fetch(request) {
    const { pathname } = new URL(request.url);
    if (pathname === "/page.js")
      return new Response(bundle, { headers: { "content-type": "text/javascript" } });
    return new Response(
      '<!doctype html><meta charset="utf-8"><title>peer</title><script type="module" src="/page.js"></script>',
      { headers: { "content-type": "text/html" } },
    );
  },
});

type Via = "peercall" | "controller";

interface Report {
  state: string;
  transport?: string;
  error?: string;
  frames: number;
}

/** The few parts of playwright-core this script uses (it is not a dependency of the repository). */
interface Page {
  on(event: "console", listener: (message: { text(): string }) => void): void;
  goto(url: string): Promise<unknown>;
  waitForFunction(fn: string, arg: undefined, options: { timeout: number }): Promise<unknown>;
  evaluate<T, A>(fn: (arg: A) => T, arg: A): Promise<T>;
}
interface Browser {
  newContext(options: {
    permissions: string[];
  }): Promise<{ newPage(): Promise<Page>; close(): Promise<void> }>;
  close(): Promise<void>;
}
interface Chromium {
  launch(options: { executablePath: string; headless: boolean; args: string[] }): Promise<Browser>;
}

let exit = 1;
let browser: Browser | undefined;
try {
  const keyFile = join(dir, "key.json");
  await generateKeyFile(keyFile);
  const minter = await createMinter({ keyFile, kid: "e2e-1", app: "e2e", audience: RELAY });
  const jwksFile = join(dir, "jwks.json");
  await Bun.write(jwksFile, JSON.stringify(minter.jwks()));
  children.push(
    spawn(
      `${bin}/wavix-relay`,
      [
        "--jwks",
        jwksFile,
        "--audience",
        RELAY,
        "--tls-self-signed",
        "--bind",
        "127.0.0.1:4443",
        "--web-bind",
        "127.0.0.1:4444",
        "--ops-bind",
        "127.0.0.1:9109",
      ],
      { cwd: root, stdio: ["ignore", "inherit", "inherit"] },
    ),
  );
  const fingerprint = await until("the relay", 20, async () => {
    const response = await fetch("http://127.0.0.1:4444/certificate.sha256");
    return response.ok && (await response.text()).trim();
  });

  const { chromium: browserType } = (await import(`${playwrightCore}/index.js`)) as {
    chromium: Chromium;
  };
  browser = await browserType.launch({
    executablePath: chromium,
    headless: true,
    args: [
      "--use-fake-device-for-media-stream",
      "--use-fake-ui-for-media-stream",
      "--autoplay-policy=no-user-gesture-required",
    ],
  });
  const opened = browser;

  /** The contexts of the running case, closed after it so they release the microphone. */
  const open: { close(): Promise<void> }[] = [];
  async function person(label: string): Promise<Page> {
    const context = await opened.newContext({ permissions: ["microphone"] });
    open.push(context);
    const page = await context.newPage();
    page.on("console", (message) => console.log(`[${label}] ${message.text()}`));
    await page.goto(`http://localhost:${PAGE_PORT}/`);
    await page.waitForFunction("window.wavixPeer !== undefined", undefined, { timeout: 10_000 });
    return page;
  }

  async function dial(
    page: Page,
    me: string,
    peer: string,
    callId: string,
    transport: "webtransport" | "websocket",
    via: Via,
  ): Promise<void> {
    const tokens = await mintCallTokens(minter, { callId, me, peer, lim: { maxKbps: 64 } });
    const input = {
      // WebTransport on QUIC; the WebSocket on the plain listener (as behind a proxy).
      url: `${transport === "websocket" ? WEB : QUIC}/wavix/e2e/${tokens.room}`,
      fingerprint,
      // A single token on the WebSocket only forces the fallback.
      token: transport === "websocket" ? tokens.websocket : tokens,
      me: tokens.self,
      peer: tokens.peerBroadcast,
      forceWebSocket: transport === "websocket",
      via,
    };
    await page.evaluate((arg) => {
      const w = window as unknown as {
        wavixPeer: {
          call(input: unknown): Promise<void>;
          callThroughController(input: unknown): void;
        };
        WebTransport?: unknown;
      };
      if (arg.forceWebSocket) w.WebTransport = undefined;
      if (arg.via === "controller") w.wavixPeer.callThroughController(arg);
      else void w.wavixPeer.call(arg);
    }, input);
  }

  const report = (page: Page): Promise<Report> =>
    page.evaluate(
      () => (window as unknown as { wavixPeer: { report: Report } }).wavixPeer.report,
      undefined,
    );

  const failures: string[] = [];
  type Transport = "webtransport" | "websocket";
  const cases: { alice: Transport; bob: Transport; gapMs: number; via: Via }[] = [];
  for (const [alice, bob] of [
    ["webtransport", "webtransport"],
    ["websocket", "websocket"],
    // One person's network blocks UDP: the two sides sit on different transports.
    ["webtransport", "websocket"],
    ["websocket", "webtransport"],
  ] as const) {
    // The callee answers a while after the caller joined, or both join at once.
    for (const gapMs of [2000, 0]) cases.push({ alice, bob, gapMs, via: "peercall" });
  }
  // What an app runs (useCall's controller), the callee answering after a ring.
  for (const gapMs of [2000, 25_000]) {
    cases.push({ alice: "webtransport", bob: "webtransport", gapMs, via: "controller" });
    cases.push({ alice: "websocket", bob: "websocket", gapMs, via: "controller" });
  }
  for (const { alice: aliceTransport, bob: bobTransport, gapMs, via } of cases) {
    const name = `${via}: alice ${aliceTransport}, bob ${bobTransport}, ${gapMs > 0 ? `callee answers ${gapMs / 1000} s later` : "both at once"}`;
    if (only && !name.includes(only)) continue;
    // The controller does not expose frames: "live" (the peer's media arrived) is its check.
    const minFrames = via === "controller" ? -1 : 10;
    // Ids shaped as an app's (UUIDs), not short words.
    const callId = crypto.randomUUID();
    const [aliceId, bobId] = [crypto.randomUUID(), crypto.randomUUID()];
    const alice = await person("alice");
    const bob = await person("bob");
    await dial(alice, aliceId, bobId, callId, aliceTransport, via);
    if (gapMs > 0) await Bun.sleep(gapMs);
    await dial(bob, bobId, aliceId, callId, bobTransport, via);
    const deadline = Date.now() + 15_000;
    let a = await report(alice);
    let b = await report(bob);
    const done = () =>
      a.state === "live" && b.state === "live" && a.frames > minFrames && b.frames > minFrames;
    while (Date.now() < deadline && !done()) {
      await Bun.sleep(250);
      a = await report(alice);
      b = await report(bob);
    }
    const ok = done() && a.transport === aliceTransport && b.transport === bobTransport;
    console.log(
      `${ok ? "PASS" : "FAIL"}: ${name}: alice ${JSON.stringify(a)}, bob ${JSON.stringify(b)}`,
    );
    if (!ok) failures.push(name);
    // A fake microphone still held with other constraints refuses the next capture.
    for (const context of open.splice(0)) await context.close().catch(() => undefined);
  }
  const metrics = await (await fetch("http://127.0.0.1:9109/metrics")).text();
  console.log(
    metrics
      .split("\n")
      .filter((line) => /^wavix_relay_(bytes|sessions)/.test(line))
      .join("\n"),
  );
  exit = failures.length === 0 ? 0 : 1;
  if (failures.length > 0) console.error("FAIL:", failures.join("; "));
} catch (error) {
  console.error(error instanceof Error ? error.message : error);
} finally {
  await browser?.close().catch(() => undefined);
  pageServer.stop(true);
  for (const child of children) child.kill("SIGTERM");
  await Bun.sleep(500);
  for (const child of children) if (child.exitCode === null) child.kill("SIGKILL");
  await rm(dir, { recursive: true, force: true });
}
process.exit(exit);
