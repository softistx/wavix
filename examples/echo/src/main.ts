import { type MicPublisher, Session } from "@softistx/wavix-client";
import { median } from "./stats";

/**
 * Dev mode (`wavix-relay --dev`) is anonymous and the paths are absolute.
 * Token mode (`?app=&room=&tokenA=&tokenB=`, see scripts/mint-dev-token.ts)
 * dials `/wavix/<app>/<room>`, so the paths are relative to that room.
 */
const params = new URLSearchParams(location.search);
const TOKENS = params.has("tokenA") && params.has("tokenB");
const ROOM = TOKENS ? "" : "wavix/echo/room";
const at = (id: string): string => (ROOM ? `${ROOM}/${id}` : id);
const PROBES = 20;

function element(id: string): HTMLElement {
  const found = document.getElementById(id);
  if (!found) throw new Error(`missing #${id}`);
  return found;
}

const urlInput = element("url") as HTMLInputElement;
const startButton = element("start") as HTMLButtonElement;
const pingButton = element("ping") as HTMLButtonElement;

const results = {
  status: "idle",
  transport: "",
  rttMs: undefined as number | undefined,
  delayMs: undefined as number | undefined,
  /** Latest frame's parts: capture to arrival, playout buffer, output latency (ms). */
  last: [0, 0, 0] as [number, number, number],
};
(window as unknown as { wavixEcho: typeof results }).wavixEcho = results;

function show(id: string, text: string): void {
  element(id).textContent = text;
}

function setStatus(text: string): void {
  results.status = text;
  show("status", text);
}

async function fingerprint(relayUrl: string): Promise<string> {
  const http = new URL(relayUrl);
  http.protocol = "http:";
  http.pathname = "/certificate.sha256";
  const response = await fetch(http);
  if (!response.ok) throw new Error(`fingerprint request failed: ${response.status}`);
  return (await response.text()).trim();
}

function tokenOf(
  name: string,
): { token: { webtransport: string; websocket: string } } | Record<string, never> {
  const webtransport = params.get(name);
  const websocket = params.get(`${name}ws`);
  return webtransport && websocket ? { token: { webtransport, websocket } } : {};
}

async function start(): Promise<void> {
  startButton.disabled = true;
  try {
    setStatus("connecting");
    const base = urlInput.value;
    const url = TOKENS
      ? `${base.replace(/\/$/, "")}/wavix/${params.get("app")}/${params.get("room")}`
      : base;
    const certificateFingerprint = await fingerprint(base);
    // Two sessions of this page: "a" talks, "b" is the far end that hears a and answers pings.
    const a = await Session.connect({ url, certificateFingerprint, ...tokenOf("tokenA") });
    const b = await Session.connect({ url, certificateFingerprint, ...tokenOf("tokenB") });
    results.transport = a.transport;
    show(
      "transport",
      a.fallbackReason
        ? `${a.transport} (${a.fallbackReason}, ${a.info.connectMs} ms)`
        : a.transport,
    );

    const localA = a.publish(at("u-a"));
    const localB = b.publish(at("u-b"));
    const stream = await navigator.mediaDevices.getUserMedia({
      audio: { echoCancellation: true, noiseSuppression: true, channelCount: 1 },
    });
    const mic: MicPublisher = await localA.publishMic(stream);

    const remoteA = await b.subscribe(at("u-a"));
    const delays: number[] = [];
    remoteA.playAudio({
      onFrame: (frame) => {
        const capturedAt = mic.captureTime(frame.header.sequence);
        if (capturedAt === undefined) return;
        const delay = frame.receivedAt - capturedAt + frame.playoutDelayMs + frame.outputLatencyMs;
        results.last = [frame.receivedAt - capturedAt, frame.playoutDelayMs, frame.outputLatencyMs];
        delays.push(delay);
        if (delays.length > 200) delays.shift();
        results.delayMs = median(delays);
        show("delay", `${results.delayMs?.toFixed(0)} ms`);
      },
    });
    // b answers each ping from a with a pong on its own events track.
    remoteA.onEvent((event) => {
      if (event.type === "ping") localB.sendEvent({ type: "pong", id: event.id, t: event.t });
    });

    const remoteB = await a.subscribe(at("u-b"));
    const pending = new Map<number, (rtt: number) => void>();
    remoteB.onEvent((event) => {
      if (event.type !== "pong") return;
      pending.get(event.id)?.(performance.now() - event.t);
      pending.delete(event.id);
    });

    pingButton.disabled = false;
    pingButton.onclick = async () => {
      pingButton.disabled = true;
      const rtts: number[] = [];
      for (let id = 1; id <= PROBES; id++) {
        const answer = new Promise<number>((resolve) => {
          pending.set(id, resolve);
          setTimeout(() => resolve(Number.NaN), 2000);
        });
        localA.sendEvent({ type: "ping", id, t: performance.now() });
        const rtt = await answer;
        if (!Number.isNaN(rtt)) rtts.push(rtt);
        await new Promise((r) => setTimeout(r, 100));
      }
      results.rttMs = median(rtts);
      show(
        "rtt",
        results.rttMs === undefined
          ? "no answer"
          : `${results.rttMs.toFixed(1)} ms (${rtts.length}/${PROBES})`,
      );
      pingButton.disabled = false;
    };
    setStatus("running");
  } catch (error) {
    setStatus(`error: ${error instanceof Error ? error.message : String(error)}`);
    startButton.disabled = false;
  }
}

startButton.onclick = () => void start();
