/**
 * Headless-Chromium run of a relay-side close (issue #74): a host and a guest
 * in a one-to-many room through a local relay, the guest's session closed
 * through the admin API (`closeParticipant`, as a mute or a revoked floor
 * does). The guest's tab must not crash, and the guest must rejoin with a new
 * token.
 *
 *   bun scripts/e2e-room-close-browser.ts
 *
 * Needs: `cargo build -p wavix-relay` (or WAVIX_BIN pointing at a folder that
 * holds `wavix-relay`), and playwright-core with a Chromium (PLAYWRIGHT_CORE =
 * path to the package, CHROMIUM = path to the executable). RUNS (default 5)
 * repeats the close; MODE is `controller` (useRoom's controller, the default)
 * or `bare` (a Session with no room); GUEST is `publish` (default) or
 * `listen`. CHROMIUM_LOG=1 sends Chromium's own log to stderr. Never run in
 * CI. Nothing it starts outlives it.
 *
 * Stress and bisection knobs: CAMERA (`host`, `guest`, `both`), CLOSES (closes
 * per run) and GAP_MS (pause after each rejoin); MODE=synthetic (a bare
 * Session writing fake media, no capture, no WebCodecs); CANVAS=0 (no video
 * decoders); NO_MSTP (`guest`, `host`, `both`: capture through a <video>
 * element); DGRAM=off (the guest sends no datagrams); ENC_OUT=drop (the
 * encoder runs, its chunks are dropped); HOST_PUBLISH=0 (the host joins
 * without publishing, so the guest subscribes to a broadcast that never
 * comes); SCREEN_CANVAS=1 (a screen canvas per peer, as `room.screenRef`);
 * CAMERA_OPTS=1 (camera constraints configured, the camera never started);
 * METERS=1 (the level meters read on every animation frame, as `useRoom`);
 * INIT (a script file run in the page before the client loads).
 *
 * Issue #74, as measured with CAMERA=both CANVAS=0 CLOSES=40 GAP_MS=300 on
 * headless Chromium 161: the renderer crashed (SIGSEGV, null read on
 * CrRendererMain) in 9 of 10 runs. @moq/net polls `getStats()` every 100 ms;
 * with it hidden (`stats-guard.ts` in wavix-client), 0 of 13 full runs crashed,
 * nor did a 14th cut short by its time limit after 39 closes. A bare
 * WebTransport polled in a loop does not crash, so the exact Chromium fault is
 * not known. Chrome 159 has no `getStats` and never crashed. See
 * docs/troubleshooting.md.
 */
import { type ChildProcess, spawn } from "node:child_process";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import {
  closeParticipant,
  createMinter,
  generateKeyFile,
  mintRoomTokens,
} from "../packages/wavix-server/src";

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
const OPS = "http://127.0.0.1:9109";
const PAGE_PORT = 3201;
const runs = Number(process.env.RUNS ?? 5);
const mode = process.env.MODE ?? "controller";
const guestPublishes = (process.env.GUEST ?? "publish") === "publish";
/** HOST_PUBLISH=0: the host joins without publishing, so the guest waits on a broadcast that never comes. */
const hostPublishes = process.env.HOST_PUBLISH !== "0";
/** The rejoin token has no publish grant, as when the app mutes the guest. */
const revoke = process.env.REVOKE === "1";
/** Who turns the camera on: `host`, `guest`, `both` or nobody (default). */
const camera = process.env.CAMERA ?? "";
/** How many times each run closes the guest's session, and the pause after each rejoin. */
const closes = Number(process.env.CLOSES ?? 1);
const gapMs = Number(process.env.GAP_MS ?? 1000);

const children: ChildProcess[] = [];
const dir = await mkdtemp(join(tmpdir(), "wavix-close-e2e-"));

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
    await Bun.sleep(100);
  }
}

const built = await Bun.build({
  entrypoints: [join(import.meta.dir, "e2e-room-close", "page.ts")],
  target: "browser",
  format: "esm",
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
      '<!doctype html><meta charset="utf-8"><title>room</title><script type="module" src="/page.js"></script>',
      { headers: { "content-type": "text/html" } },
    );
  },
});

interface Report {
  state: string;
  reconnects: number;
  transport: string;
  error: string;
}
/** The few parts of playwright-core this script uses (it is not a dependency of the repository). */
interface Page {
  on(event: "console", listener: (message: { text(): string }) => void): void;
  on(event: "crash", listener: () => void): void;
  goto(url: string): Promise<unknown>;
  addInitScript(script: string): Promise<void>;
  exposeFunction(name: string, fn: (arg: { publish: boolean }) => unknown): Promise<void>;
  waitForFunction(fn: string, arg: undefined, options: { timeout: number }): Promise<unknown>;
  evaluate<T, A>(fn: (arg: A) => T, arg: A): Promise<T>;
}
interface Context {
  newPage(): Promise<Page>;
  close(): Promise<void>;
}
interface Browser {
  newContext(options: { permissions: string[] }): Promise<Context>;
  close(): Promise<void>;
  version(): string;
}
interface Chromium {
  launch(options: {
    executablePath: string;
    headless: boolean;
    args: string[];
    env?: Record<string, string | undefined>;
  }): Promise<Browser>;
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
        "127.0.0.1:4445",
        "--ops-bind",
        "127.0.0.1:9109",
      ],
      { cwd: root, stdio: ["ignore", "inherit", "inherit"] },
    ),
  );
  const fingerprint = await until("the relay", 20, async () => {
    const response = await fetch("http://127.0.0.1:4445/certificate.sha256");
    return response.ok && (await response.text()).trim();
  });

  const { chromium: browserType } = (await import(`${playwrightCore}/index.js`)) as {
    chromium: Chromium;
  };
  const verbose = process.env.CHROMIUM_LOG === "1";
  browser = await browserType.launch({
    executablePath: chromium,
    headless: true,
    args: [
      "--use-fake-device-for-media-stream",
      "--use-fake-ui-for-media-stream",
      "--autoplay-policy=no-user-gesture-required",
      ...(verbose ? ["--enable-logging=stderr", "--v=1"] : []),
    ],
  });
  console.log(
    `browser ${browser.version()}, mode ${mode}, guest ${guestPublishes ? "publishes" : "listens"}, revoke ${revoke}, camera ${camera || "none"}`,
  );
  const opened = browser;
  const roomId = crypto.randomUUID();

  let revoked = false;
  async function person(
    label: string,
    me: string,
  ): Promise<{ page: Page; context: Context; crashed: () => boolean }> {
    const context = await opened.newContext({ permissions: ["microphone", "camera"] });
    const page = await context.newPage();
    const noMstp = process.env.NO_MSTP ?? "";
    if (noMstp === "both" || label.startsWith(noMstp || "-")) {
      // Bisection knob: hide MediaStreamTrackProcessor so capture takes the <video> path.
      await page.addInitScript("delete globalThis.MediaStreamTrackProcessor");
    }
    if (process.env.DGRAM === "off" && label === "guest") {
      // Bisection knob: the guest sends no datagrams (moq falls back to streams).
      await page.addInitScript(
        `Object.defineProperty(WebTransportDatagramDuplexStream.prototype, "maxDatagramSize", { get: () => 0 })`,
      );
    }
    if (process.env.INIT) {
      // Bisection knob: any script file, run in the page before the client loads.
      await page.addInitScript(await Bun.file(process.env.INIT).text());
    }
    if (process.env.ENC_OUT === "drop") {
      // Bisection knob: the camera's VideoEncoder still encodes, but its chunks never reach the transport.
      await page.addInitScript(
        "{ const V = VideoEncoder; globalThis.VideoEncoder = class extends V { constructor(init) { super({ ...init, output: () => {} }); } }; }",
      );
    }
    let crashed = false;
    page.on("crash", () => {
      crashed = true;
      console.log(`[${label}] CRASH`);
    });
    page.on("console", (message) => console.log(`[${label}] ${message.text()}`));
    await page.exposeFunction("wavixMint", async ({ publish }) => {
      const allowed = publish && !(revoked && me.startsWith("guest"));
      const tokens = await mintRoomTokens(minter, { roomId, me, publish: allowed });
      return {
        url: `${QUIC}/wavix/e2e/${tokens.room}`,
        token: { webtransport: tokens.webtransport, websocket: tokens.websocket },
        certificateFingerprint: fingerprint,
        ...(tokens.self ? { me: tokens.self } : {}),
      };
    });
    const query = new URLSearchParams();
    if (process.env.CANVAS === "0") query.set("nocanvas", "");
    if (process.env.SCREEN_CANVAS === "1") query.set("screencanvas", "");
    if (process.env.CAMERA_OPTS === "1") query.set("cameraopts", "");
    if (process.env.METERS === "1") query.set("meters", "");
    await page.goto(`http://localhost:${PAGE_PORT}/?${query}`);
    await page.waitForFunction("window.wavixRoom !== undefined", undefined, { timeout: 10_000 });
    return { page, context, crashed: () => crashed };
  }
  const report = (page: Page): Promise<Report> =>
    page.evaluate(
      () => (window as unknown as { wavixRoom: { report: Report } }).wavixRoom.report,
      undefined,
    );

  const failures: string[] = [];
  for (let run = 1; run <= runs; run++) {
    const hostId = `host${run}`;
    const guestId = `guest${run}`;
    const host = await person("host", hostId);
    const guest = await person("guest", guestId);
    await host.page.evaluate(
      (arg) =>
        (
          window as unknown as {
            wavixRoom: { controller(p: boolean, n: string[], c: boolean): void };
          }
        ).wavixRoom.controller(arg.publish, arg.peers, arg.camera),
      {
        publish: hostPublishes,
        peers: [`u-${guestId}`],
        camera: camera === "host" || camera === "both",
      },
    );
    if (mode === "bare") {
      await guest.page.evaluate(
        () => (window as unknown as { wavixRoom: { bare(): Promise<void> } }).wavixRoom.bare(),
        undefined,
      );
    } else if (mode === "synthetic") {
      await guest.page.evaluate(
        () => (window as unknown as { wavixRoom: { synthetic(): void } }).wavixRoom.synthetic(),
        undefined,
      );
    } else {
      await guest.page.evaluate(
        (arg) =>
          (
            window as unknown as {
              wavixRoom: { controller(p: boolean, n: string[], c: boolean): void };
            }
          ).wavixRoom.controller(arg.publish, arg.peers, arg.camera),
        {
          publish: guestPublishes,
          peers: [`u-${hostId}`],
          camera: camera === "guest" || camera === "both",
        },
      );
    }
    await until(
      "both live",
      15,
      async () =>
        (await report(host.page)).state === "live" && (await report(guest.page)).state === "live",
    );
    // Let the media flow a moment so the decoders and encoders are busy.
    await Bun.sleep(1500);
    let back = false;
    for (let round = 1; round <= closes; round++) {
      const before = (await report(guest.page)).reconnects;
      revoked = revoke;
      const closed = await closeParticipant({
        minter,
        relayUrl: OPS,
        room: `r-${roomId}`,
        participant: `u-${guestId}`,
      });
      console.log(`run ${run}.${round}: closed ${closed} session(s) of the guest`);
      // The guest goes back live with a new token (or ends cleanly in bare mode).
      const deadline = Date.now() + 8000;
      back = false;
      while (Date.now() < deadline && !guest.crashed()) {
        await Bun.sleep(100);
        const r = await report(guest.page).catch(() => undefined);
        if (!r) continue;
        back = mode === "bare" ? r.state === "closed" : r.state === "live" && r.reconnects > before;
        if (back) break;
      }
      if (!back) break;
      await Bun.sleep(gapMs);
    }
    const ok = back && !guest.crashed() && !host.crashed();
    console.log(
      `${ok ? "PASS" : "FAIL"}: run ${run}${guest.crashed() ? " (guest crashed)" : ""}${host.crashed() ? " (host crashed)" : ""}`,
    );
    if (!ok) failures.push(`run ${run}`);
    revoked = false;
    for (const c of [guest.context, host.context]) await c.close().catch(() => undefined);
  }
  exit = failures.length === 0 ? 0 : 1;
  console.log(`${runs - failures.length}/${runs} runs passed`);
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
