/**
 * Headless-Chromium run of examples/agent: speech in, a spoken reply out.
 *
 *   bun scripts/e2e-agent-browser.ts [--wav crates/wavix-agent/fixtures/stt/en.wav]
 *
 * It starts a dev relay, the agent (with the models in `models/`), a fake
 * brain and the example's dev server, drives Chromium with a fake microphone
 * that plays the WAV once, waits for the reply to be heard, then prints the
 * time of each stage and checks that frames really reached the audio output.
 *
 * Needs: `cargo build --release -p wavix-agent -p wavix-relay`,
 * `scripts/fetch-models.sh`, espeak-ng, and playwright-core with a Chromium
 * (PLAYWRIGHT_CORE = path to the package, CHROMIUM = path to the executable).
 * Nothing it starts outlives it.
 */
import { type ChildProcess, spawn } from "node:child_process";
import { loadavg } from "node:os";
import { resolve } from "node:path";
import { createFakeBrain } from "../packages/wavix-server/src";

const root = resolve(import.meta.dir, "..");
const wav = argument("--wav") ?? "crates/wavix-agent/fixtures/stt/en.wav";
const reply = "Hello there. I am glad to help you today.";
const bin = process.env.WAVIX_BIN ?? `${root}/target/release`;
const playwrightCore = process.env.PLAYWRIGHT_CORE;
const chromium = process.env.CHROMIUM;
if (!playwrightCore || !chromium) {
  console.error("PLAYWRIGHT_CORE and CHROMIUM are required (see the header of this script)");
  process.exit(2);
}

function argument(name: string): string | undefined {
  const at = process.argv.indexOf(name);
  return at < 0 ? undefined : process.argv[at + 1];
}

const children: ChildProcess[] = [];
function run(command: string, args: string[], env: Record<string, string> = {}): ChildProcess {
  const child = spawn(command, args, {
    cwd: root,
    env: { ...process.env, ...env },
    stdio: ["ignore", "ignore", "inherit"],
  });
  children.push(child);
  return child;
}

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

const brain = createFakeBrain({ reply, deltaDelayMs: 20 });
const brainServer = Bun.serve({ port: 8788, fetch: (request) => brain.handle(request) });
const secretFile = `${process.env.TMPDIR ?? "/tmp"}/wavix-e2e-secret-${process.pid}`;
await Bun.write(
  secretFile,
  `${Buffer.from(crypto.getRandomValues(new Uint8Array(32))).toString("base64")}\n`,
);

let exit = 1;
try {
  run(`${bin}/wavix-relay`, ["--dev"]);
  await until(
    "the relay",
    20,
    async () => (await fetch("http://127.0.0.1:4443/certificate.sha256")).ok,
  );
  run(`${bin}/wavix-agent`, [
    "--secret-file",
    secretFile,
    "--allow-relay",
    "127.0.0.1:4443",
    "--models-dir",
    process.env.WAVIX_MODELS_DIR ?? `${root}/models`,
    "--insecure-tls",
    "--anonymous",
    "--brain",
    "main=http://127.0.0.1:8788/turn",
  ]);
  await until("the agent", 120, async () => (await fetch("http://127.0.0.1:7451/health")).ok);
  run("bun", ["examples/agent/dev.ts"], { WAVIX_AGENT_SECRET_FILE: secretFile, PORT: "3100" });
  await until("the page", 20, async () => (await fetch("http://127.0.0.1:3100/")).ok);

  const { chromium: browserType } = (await import(`${playwrightCore}/index.js`)) as {
    chromium: Chromium;
  };
  const browser = await browserType.launch({
    executablePath: chromium,
    headless: true,
    args: [
      "--use-fake-device-for-media-stream",
      "--use-fake-ui-for-media-stream",
      `--use-file-for-fake-audio-capture=${resolve(root, wav)}%noloop`,
      "--autoplay-policy=no-user-gesture-required",
    ],
  });
  try {
    const page = await (await browser.newContext({ permissions: ["microphone"] })).newPage();
    page.on("pageerror", (error) => console.error("page error:", error.message));
    await page.goto("http://127.0.0.1:3100/");
    await page.click("#start");

    // Done when the reply has been played and the agent listens again.
    await page.waitForFunction(
      () => {
        const w = (window as unknown as { wavixAgent: Wavix }).wavixAgent;
        const last = [...w.events].reverse().find((e) => e.type === "state");
        return (w.audio?.played ?? 0) > 20 && last?.type === "state" && last.state === "listening";
      },
      undefined,
      { timeout: 90_000 },
    );
    const run1 = await page.evaluate(() => (window as unknown as { wavixAgent: Wavix }).wavixAgent);
    report(run1);
    exit = check(run1) ? 0 : 1;
  } finally {
    await browser.close();
  }
} catch (error) {
  console.error(error instanceof Error ? error.message : error);
} finally {
  for (const child of children) child.kill("SIGTERM");
  await Bun.sleep(500);
  for (const child of children) if (child.exitCode === null) child.kill("SIGKILL");
  brainServer.stop(true);
  await Bun.file(secretFile)
    .delete()
    .catch(() => undefined);
}
process.exit(exit);

/** The few parts of playwright-core this script uses (it is not a dependency of the repository). */
interface Chromium {
  launch(options: { executablePath: string; headless: boolean; args: string[] }): Promise<{
    newContext(options: { permissions: string[] }): Promise<{
      newPage(): Promise<{
        on(event: "pageerror", listener: (error: Error) => void): void;
        goto(url: string): Promise<unknown>;
        click(selector: string): Promise<void>;
        waitForFunction(
          fn: () => boolean,
          arg: undefined,
          options: { timeout: number },
        ): Promise<unknown>;
        evaluate<T>(fn: () => T): Promise<T>;
      }>;
    }>;
    close(): Promise<void>;
  }>;
}

interface Wavix {
  events: ({ at: number; type: string } & Record<string, unknown>)[];
  audio?: {
    played: number;
    received: number;
    dropped: number;
    underruns: number;
    peakLevel: number;
    firstPlayAt?: number;
  };
}

function at(w: Wavix, match: (e: Wavix["events"][number]) => boolean): number | undefined {
  return w.events.find(match)?.at;
}

function report(w: Wavix): void {
  const speechEnd = at(w, (e) => e.type === "speech" && e.phase === "end" && e.turn === true);
  const final = at(w, (e) => e.type === "transcript" && e.kind === "final");
  const delta = at(w, (e) => e.type === "reply");
  const speaking = at(w, (e) => e.type === "state" && e.state === "speaking");
  const first = w.audio?.firstPlayAt;
  const rel = (t: number | undefined): string =>
    t === undefined || speechEnd === undefined ? "n/a" : `${Math.round(t - speechEnd)} ms`;
  const latency = w.events.find((e) => e.type === "latency")?.stages;
  console.log("--- first-audio time, from the end of speech as the page saw it ---");
  console.log(`speech end (VAD edge)  0 ms`);
  console.log(`STT final              ${rel(final)}`);
  console.log(`first brain delta      ${rel(delta)}`);
  console.log(`first TTS audio sent   ${rel(speaking)}`);
  console.log(`first frame played     ${rel(first)}`);
  console.log("agent-side stages (ms):", JSON.stringify(latency));
  console.log("received audio:", JSON.stringify(w.audio));
  console.log(
    `load average: ${loadavg()
      .map((n) => n.toFixed(2))
      .join(" ")}`,
  );
}

function check(w: Wavix): boolean {
  const audio = w.audio;
  const ok =
    !!audio && audio.played > 20 && audio.peakLevel > 0.02 && audio.firstPlayAt !== undefined;
  console.log(
    ok ? "PASS: the spoken reply arrived and played" : "FAIL: no audible reply reached the page",
  );
  return ok;
}
