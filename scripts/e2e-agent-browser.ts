/**
 * Headless-Chromium run of examples/agent: speech in, a spoken reply out, the
 * latency budget on both transports, and a barge-in.
 *
 *   bun scripts/e2e-agent-browser.ts [--wav crates/wavix-agent/fixtures/stt/en.wav] [--turns 10]
 *
 * It starts a dev relay, the agent (with the models in `models/`), a fake
 * brain and the example's dev server, then drives Chromium with a fake
 * microphone that plays a WAV built from the fixture:
 *
 *  1. `webtransport` and `websocket`: `--turns` utterances, each followed by
 *     silence while the agent answers. Per turn it prints the agent's own
 *     stages and what the page saw; the median of "first audio minus the
 *     brain's time" must be at most 550 ms on both transports (the 800 ms
 *     pilot target is reported, not gated).
 *  2. `barge-in`: a second utterance starts while the agent speaks a long
 *     reply. It prints how long the voice took to stop and checks that the next
 *     brain request carries what was heard.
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
const turns = Number(argument("--turns") ?? "10");
const BUDGET_MS = 550;
const PILOT_TARGET_MS = 800;
const SHORT_REPLY = "Hello there. I am glad to help you today.";
const LONG_REPLY =
  "Sure, let me walk you through it. First, the market opens at eight in the morning. " +
  "Then the bakery near the square sells fresh bread until noon. " +
  "After that you can follow the river path back to the old bridge. " +
  "If the weather turns, there is a covered arcade on the way. " +
  "I can also suggest a few cafes along the route if you like.";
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

/** A 16 kHz mono PCM16 WAV made of the fixture's speech and silences, in order. */
async function timeline(parts: ("speech" | number)[]): Promise<Uint8Array> {
  const source = new Uint8Array(await Bun.file(resolve(root, wav)).arrayBuffer());
  // The fixture is a canonical 44-byte-header PCM16 WAV at 16 kHz.
  const speech = source.subarray(44);
  const chunks = parts.map((part) =>
    part === "speech" ? speech : new Uint8Array(Math.round(part * 16_000) * 2),
  );
  const data = new Uint8Array(chunks.reduce((n, c) => n + c.length, 0));
  let at = 0;
  for (const chunk of chunks) {
    data.set(chunk, at);
    at += chunk.length;
  }
  const out = new Uint8Array(44 + data.length);
  out.set(source.subarray(0, 44));
  const view = new DataView(out.buffer);
  view.setUint32(4, 36 + data.length, true);
  view.setUint32(40, data.length, true);
  out.set(data, 44);
  return out;
}

let longReply = false;
const brain = createFakeBrain({
  reply: () => (longReply ? LONG_REPLY : SHORT_REPLY),
  deltaDelayMs: 20,
});
const brainServer = Bun.serve({ port: 8788, fetch: (request) => brain.handle(request) });
const secretFile = `${process.env.TMPDIR ?? "/tmp"}/wavix-e2e-secret-${process.pid}`;
const wavFile = `${process.env.TMPDIR ?? "/tmp"}/wavix-e2e-${process.pid}.wav`;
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

  /** One browser with a fake microphone playing `audio`, the page opened with `query`. */
  async function session<T>(
    audio: Uint8Array,
    query: string,
    drive: (page: Page) => Promise<T>,
  ): Promise<T> {
    await Bun.write(wavFile, audio);
    const browser = await browserType.launch({
      executablePath: chromium as string,
      headless: true,
      args: [
        "--use-fake-device-for-media-stream",
        "--use-fake-ui-for-media-stream",
        `--use-file-for-fake-audio-capture=${wavFile}%noloop`,
        "--autoplay-policy=no-user-gesture-required",
      ],
    });
    try {
      const page = await (await browser.newContext({ permissions: ["microphone"] })).newPage();
      page.on("pageerror", (error) => console.error("page error:", error.message));
      await page.goto(`http://127.0.0.1:3100/${query}`);
      await page.click("#start");
      return await drive(page);
    } finally {
      await browser.close();
    }
  }

  const failures: string[] = [];
  const medians: Record<string, { wavix: number; page: number }> = {};
  for (const transport of ["webtransport", "websocket"] as const) {
    longReply = false;
    const utterance = ["speech", 7] as const;
    const audio = await timeline(Array.from({ length: turns }, () => [...utterance]).flat());
    const w = await session(
      audio,
      transport === "websocket" ? "?transport=websocket" : "",
      (page) => collect(page, turns),
    );
    console.log(`\n=== ${transport}, ${turns} turns ===`);
    console.log(`transport used by the page: ${w.transport}`);
    if (w.transport !== transport) failures.push(`${transport}: the page used ${w.transport}`);
    const result = budget(w, transport);
    if (result) medians[transport] = result;
    else failures.push(`${transport}: fewer than ${turns} complete turns`);
  }
  for (const [transport, m] of Object.entries(medians)) {
    const ok = m.wavix <= BUDGET_MS && m.page <= BUDGET_MS;
    console.log(
      `${ok ? "PASS" : "FAIL"}: ${transport} median budget ${m.wavix} ms (agent) / ${m.page} ms (page), gate ${BUDGET_MS} ms; pilot target ${PILOT_TARGET_MS} ms (not gated)`,
    );
    if (!ok) failures.push(`${transport} budget`);
  }

  // Barge-in: the second utterance starts 3 s after the first ends, while the
  // long reply is being spoken.
  longReply = true;
  const requestsBefore = brain.requests.length;
  const bargeWav = await timeline(["speech", 3, "speech", 6]);
  const barge = await session(bargeWav, "", async (page) => {
    await page.waitForFunction(
      () => {
        const w = (window as unknown as { wavixAgent: Wavix }).wavixAgent;
        return w.events.some((e) => e.type === "interrupted") && (w.audio?.played ?? 0) > 5;
      },
      undefined,
      { timeout: 60_000 },
    );
    // Let the second turn's reply start so the brain sees the second request.
    await Bun.sleep(8000);
    return page.evaluate(() => (window as unknown as { wavixAgent: Wavix }).wavixAgent);
  });
  console.log("\n=== barge-in ===");
  if (!reportBargeIn(barge, requestsBefore)) failures.push("barge-in");

  console.log(
    `load average: ${loadavg()
      .map((n) => n.toFixed(2))
      .join(" ")}`,
  );
  exit = failures.length === 0 ? 0 : 1;
  if (failures.length > 0) console.error("FAIL:", failures.join(", "));
} catch (error) {
  console.error(error instanceof Error ? error.message : error);
} finally {
  for (const child of children) child.kill("SIGTERM");
  await Bun.sleep(500);
  for (const child of children) if (child.exitCode === null) child.kill("SIGKILL");
  brainServer.stop(true);
  for (const file of [secretFile, wavFile])
    await Bun.file(file)
      .delete()
      .catch(() => undefined);
}
process.exit(exit);

/** The few parts of playwright-core this script uses (it is not a dependency of the repository). */
interface Page {
  on(event: "pageerror", listener: (error: Error) => void): void;
  goto(url: string): Promise<unknown>;
  click(selector: string): Promise<void>;
  waitForFunction(
    fn: () => boolean,
    arg: undefined,
    options: { timeout: number },
  ): Promise<unknown>;
  evaluate<T>(fn: () => T): Promise<T>;
}

interface Chromium {
  launch(options: { executablePath: string; headless: boolean; args: string[] }): Promise<{
    newContext(options: { permissions: string[] }): Promise<{ newPage(): Promise<Page> }>;
    close(): Promise<void>;
  }>;
}

type PageEvent = { at: number; type: string } & Record<string, unknown>;

interface Wavix {
  events: PageEvent[];
  audio?: {
    played: number;
    received: number;
    dropped: number;
    underruns: number;
    scheduled: number;
    unmatched: number;
    peakLevel: number;
    firstPlayAt?: number;
  };
  replyStarts: number[];
  frames: { groupId: number; at: number }[];
  cuts: { groupId: number; at: number; scheduledAfter: number }[];
  transport?: string;
}

/** Waits for `count` latency events (one per answered turn), then snapshots the page. */
async function collect(page: Page, count: number): Promise<Wavix> {
  await page.waitForFunction(
    () => {
      const w = (window as unknown as { wavixAgent: Wavix }).wavixAgent;
      return w.events.filter((e) => e.type === "latency").length >= 1;
    },
    undefined,
    { timeout: 90_000 },
  );
  // Evaluated with the count baked in: the page function cannot see this scope.
  await page.waitForFunction(
    new Function(
      `const w = window.wavixAgent; return w.events.filter((e) => e.type === "latency").length >= ${count} && w.events.at(-1)?.type !== undefined;`,
    ) as () => boolean,
    undefined,
    { timeout: 30_000 + count * 14_000 },
  );
  await Bun.sleep(1500);
  return page.evaluate(() => (window as unknown as { wavixAgent: Wavix }).wavixAgent);
}

function median(values: number[]): number {
  const sorted = [...values].sort((a, b) => a - b);
  const mid = sorted.length >> 1;
  return sorted.length % 2 ? (sorted[mid] ?? 0) : ((sorted[mid - 1] ?? 0) + (sorted[mid] ?? 0)) / 2;
}

/** Per turn: the agent's stages and what the page saw. Returns the two medians. */
function budget(w: Wavix, transport: string): { wavix: number; page: number } | undefined {
  const ends = w.events.filter((e) => e.type === "speech" && e.phase === "end" && e.turn === true);
  const latencies = w.events.filter((e) => e.type === "latency");
  const agentSide: number[] = [];
  const pageSide: number[] = [];
  const brainTimes: number[] = [];
  latencies.forEach((event, i) => {
    const stages = event.stages as Record<string, number>;
    const brainMs = stages.brain_first_delta ?? 0;
    const total = stages.total ?? 0;
    agentSide.push(total - brainMs);
    brainTimes.push(brainMs);
    const end = ends[i]?.at;
    // The first reply audio due after this turn's end of speech.
    const start = end === undefined ? undefined : w.replyStarts.find((t) => t > end);
    if (end !== undefined && start !== undefined) pageSide.push(start - end - brainMs);
    console.log(
      `turn ${i + 1}: agent total ${total} ms, brain ${brainMs} ms, first audio minus brain ${total - brainMs} ms (agent) / ${
        end !== undefined && start !== undefined ? Math.round(start - end - brainMs) : "n/a"
      } ms (page); stages ${JSON.stringify(stages)}`,
    );
  });
  if (latencies.length < turns || pageSide.length < turns) return undefined;
  const result = { wavix: Math.round(median(agentSide)), page: Math.round(median(pageSide)) };
  console.log(
    `${transport}: median of ${latencies.length} turns, first audio minus brain: ${result.wavix} ms (agent), ${result.page} ms (page, includes the network legs and the playout jitter); brain time median ${Math.round(median(brainTimes))} ms (reported separately)`,
  );
  return result;
}

/** The barge-in figures. */
function reportBargeIn(w: Wavix, requestsBefore: number): boolean {
  const cut = w.events.find((e) => e.type === "interrupted");
  if (!cut) {
    console.log("FAIL: the agent was never interrupted");
    return false;
  }
  const starts = w.events.filter((e) => e.type === "speech" && e.phase === "start");
  // The second speech start is the barge-in one (the first begins the first utterance).
  const secondStart = starts.find((e) => e.at > (w.replyStarts[0] ?? 0) - 500) ?? starts[1];
  const partial = w.events.find(
    (e) => e.type === "transcript" && e.kind === "partial" && secondStart && e.at > secondStart.at,
  );
  const sinceSpeech = secondStart ? Math.round(cut.at - secondStart.at) : undefined;
  const sincePartial = partial ? Math.round(cut.at - partial.at) : undefined;
  console.log(`interrupted ${JSON.stringify({ groupId: cut.groupId, playedMs: cut.playedMs })}`);
  console.log(
    `voice silenced ${sinceSpeech ?? "n/a"} ms after the speech-start event; ${sincePartial ?? "n/a"} ms after the transcript partial that qualified it (the page stops every scheduled source on the interrupted event)`,
  );
  // The cut reply must be silent from the event on: no frame of its group is
  // scheduled after `interrupted`, and nothing of it is still scheduled on the
  // audio output 60 ms later (every source it had queued was stopped).
  const before = w.frames.filter((f) => f.groupId === cut.groupId && f.at <= cut.at).length;
  const late = w.frames.filter((f) => f.groupId === cut.groupId && f.at > cut.at).length;
  const held = w.cuts.find((c) => c.groupId === cut.groupId);
  console.log(
    `cut group ${String(cut.groupId)}: ${before} frames scheduled before the event, ${late} after it; ${held?.scheduledAfter ?? "n/a"} sources still scheduled 60 ms after; decoder metadata unmatched ${w.audio?.unmatched ?? "n/a"}`,
  );
  let ok = true;
  if (before === 0) {
    console.log("FAIL: no frame of the cut group was played before the cut");
    ok = false;
  }
  if (late !== 0) {
    console.log(`FAIL: ${late} frames of the cut group were scheduled after interrupted`);
    ok = false;
  }
  if (held?.scheduledAfter !== 0) {
    console.log(
      `FAIL: ${held?.scheduledAfter ?? "no measure"} sources of the cut group still scheduled after interrupted`,
    );
    ok = false;
  }
  if (w.audio?.unmatched !== 0) {
    console.log("FAIL: decoded audio was matched to its metadata by position, not by id");
    ok = false;
  }
  const next = brain.requests.slice(requestsBefore).at(-1);
  console.log("next brain request interrupted:", JSON.stringify(next?.interrupted));
  console.log("brain requests aborted by the agent:", brain.aborted);
  const heard = !!next?.interrupted && (next.interrupted.heardText ?? "").length > 0;
  if (!heard) console.log("FAIL: the next brain request has no interrupted.heardText");
  if (ok && heard) {
    console.log(
      "PASS: the voice stopped (no frame of the cut group after the event) and the next brain request carries what was heard",
    );
  }
  return ok && heard;
}
