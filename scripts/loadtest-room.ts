/**
 * Load test of one relay with a large room: one publisher sending video, N
 * headless subscribers, each its own QUIC session. It starts a local
 * `wavix-relay --dev` and the `wavix-loadtest` binary, samples the relay's CPU
 * and resident memory while the subscribers receive, and prints one JSON
 * report (also a table) with the delivered frame rate, delay and egress.
 *
 *   cargo build --release -p wavix-relay -p wavix-loadtest
 *   bun scripts/loadtest-room.ts --subscribers 50 --seconds 30
 *
 * Flags: --subscribers N (default 50), --seconds S (measured window, 30),
 * --kbps K (video rate, 1200), --fps F (24), --ramp-ms M (gap between joins,
 * 20). WAVIX_BIN overrides the folder holding both binaries
 * (`target/release`). Never part of the unit tests, never run in CI. The
 * publisher, the subscribers and the relay share this machine's CPU, so
 * the relay's figure is its own (`ps`), the delivered rate is a floor.
 * Nothing it starts outlives it.
 */
import { type ChildProcess, spawn } from "node:child_process";
import { resolve } from "node:path";

const root = resolve(import.meta.dir, "..");
const bin = process.env.WAVIX_BIN ?? `${root}/target/release`;

function flag(name: string, fallback: number): number {
  const i = process.argv.indexOf(`--${name}`);
  if (i < 0) return fallback;
  const value = Number(process.argv[i + 1]);
  if (!Number.isFinite(value) || value <= 0) throw new Error(`--${name} needs a positive number`);
  return value;
}

const subscribers = flag("subscribers", 50);
const seconds = flag("seconds", 30);
const kbps = flag("kbps", 1200);
const fps = flag("fps", 24);
const rampMs = flag("ramp-ms", 20);

const children: ChildProcess[] = [];
function stopAll(): void {
  for (const child of children) child.kill("SIGTERM");
}
process.on("SIGINT", () => {
  stopAll();
  process.exit(130);
});

async function sample(pid: number): Promise<{ cpu: number; rssMb: number } | undefined> {
  const ps = Bun.spawn(["ps", "-o", "%cpu=,rss=", "-p", String(pid)], { stdout: "pipe" });
  const [cpu, rss] = (await new Response(ps.stdout).text()).trim().split(/\s+/).map(Number);
  if (cpu === undefined || rss === undefined || Number.isNaN(cpu) || Number.isNaN(rss)) {
    return undefined;
  }
  return { cpu, rssMb: rss / 1024 };
}

const relay = spawn(`${bin}/wavix-relay`, ["--dev", "--bind", "127.0.0.1:4443"], {
  stdio: ["ignore", "ignore", "inherit"],
});
children.push(relay);
await Bun.sleep(1500);
if (relay.exitCode !== null || relay.pid === undefined) throw new Error("the relay did not start");

const load = spawn(
  `${bin}/wavix-loadtest`,
  [
    "--relay",
    "https://127.0.0.1:4443",
    "--subscribers",
    String(subscribers),
    "--seconds",
    String(seconds),
    "--kbps",
    String(kbps),
    "--fps",
    String(fps),
    "--ramp-ms",
    String(rampMs),
  ],
  { stdio: ["ignore", "pipe", "inherit"] },
);
children.push(load);

const relayCpu: number[] = [];
const relayRss: number[] = [];
const loadCpu: number[] = [];
let measuring = false;
let report: Record<string, unknown> | undefined;
let buffer = "";
const done = new Promise<void>((resolveDone) => load.on("exit", () => resolveDone()));
load.stdout?.on("data", (chunk: Buffer) => {
  buffer += chunk.toString();
  let newline = buffer.indexOf("\n");
  while (newline >= 0) {
    const line = buffer.slice(0, newline);
    buffer = buffer.slice(newline + 1);
    if (line === "MEASURE_START") measuring = true;
    else if (line === "MEASURE_END") measuring = false;
    else if (line.startsWith("REPORT ")) report = JSON.parse(line.slice(7));
    newline = buffer.indexOf("\n");
  }
});

const sampler = setInterval(async () => {
  if (!measuring || relay.pid === undefined || load.pid === undefined) return;
  const [r, l] = await Promise.all([sample(relay.pid), sample(load.pid)]);
  if (r) {
    relayCpu.push(r.cpu);
    relayRss.push(r.rssMb);
  }
  if (l) loadCpu.push(l.cpu);
}, 1000);

await done;
clearInterval(sampler);
stopAll();

if (!report) throw new Error("the load test printed no report");
const mean = (xs: number[]) => (xs.length ? xs.reduce((a, b) => a + b, 0) / xs.length : 0);
const max = (xs: number[]) => (xs.length ? Math.max(...xs) : 0);
const round = (x: number) => Math.round(x * 10) / 10;
const relayFigures = {
  cpuMeanPercentOfOneCore: round(mean(relayCpu)),
  cpuMaxPercentOfOneCore: round(max(relayCpu)),
  rssMeanMb: round(mean(relayRss)),
  rssMaxMb: round(max(relayRss)),
};
const loadgenFigures = { cpuMeanPercentOfOneCore: round(mean(loadCpu)) };
console.log(
  JSON.stringify(
    { scale: subscribers, kbps, fps, report, relay: relayFigures, loadgen: loadgenFigures },
    null,
    2,
  ),
);
