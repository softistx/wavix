import {
  type PlayoutStats,
  type RemoteAudio,
  Session,
  type WavixEvent,
} from "@softistx/wavix-client";

/** What `dev.ts` (standing in for an application's back end) answers to `/api/start`. */
interface Started {
  id: string;
  /** The relay's https origin. */
  relay: string;
  /** `wavix/<app>/<room>`: where this room's broadcasts live in dev mode. */
  root: string;
}

function element(id: string): HTMLElement {
  const found = document.getElementById(id);
  if (!found) throw new Error(`missing #${id}`);
  return found;
}

const startButton = element("start") as HTMLButtonElement;
const stopButton = element("stop") as HTMLButtonElement;

/** Read by the headless run (and handy in the console). */
const results = {
  status: "idle",
  events: [] as (WavixEvent & { at: number })[],
  turns: 0,
  /** What the reply audio did on this side: frames played and how loud (see `PlayoutStats`). */
  audio: undefined as PlayoutStats | undefined,
  /** `performance.now()` (ms) when the first frame of each spoken reply is due to sound. */
  replyStarts: [] as number[],
  /** The transport that won the race (`webtransport` or `websocket`). */
  transport: undefined as string | undefined,
};
(window as unknown as { wavixAgent: typeof results }).wavixAgent = results;

function setStatus(text: string): void {
  results.status = text;
  element("status").textContent = text;
}

function describe(event: WavixEvent): string {
  switch (event.type) {
    case "state":
      return `state: ${event.state}`;
    case "speech":
      return event.phase === "start"
        ? "speech-start"
        : `speech-end after ${event.ms} ms${event.turn ? " (a turn)" : " (too short)"}`;
    case "transcript":
      return `you (${event.kind}, turn ${event.turn}): ${event.text}`;
    case "interrupted":
      return `agent cut off (group ${event.groupId}, ${event.playedMs} ms played)`;
    case "reply":
      return `agent (turn ${event.turn}, sentence ${event.sentence}): ${event.text}`;
    default:
      return event.type;
  }
}

function show(event: WavixEvent): void {
  results.events.push({ ...event, at: performance.now() });
  const item = document.createElement("li");
  item.textContent = describe(event);
  element("log").append(item);
  const state = element("state");
  if (event.type === "state") state.textContent = event.state;
  if (event.type === "speech") {
    state.dataset.speaking = String(event.phase === "start");
    state.textContent = event.phase === "start" ? "hearing you" : "listening";
    if (event.phase === "end" && event.turn) {
      results.turns += 1;
      element("turns").textContent = String(results.turns);
    }
  }
}

async function fingerprint(relay: string): Promise<string> {
  const response = await fetch(new URL("/certificate.sha256", relay.replace(/^https:/, "http:")));
  if (!response.ok) throw new Error(`fingerprint request failed: ${response.status}`);
  return (await response.text()).trim();
}

let session: Session | undefined;
let audio: RemoteAudio | undefined;
let meter: ReturnType<typeof setInterval> | undefined;
let sessionId: string | undefined;

async function start(): Promise<void> {
  startButton.disabled = true;
  try {
    setStatus("starting the agent");
    const response = await fetch("/api/start", { method: "POST" });
    if (!response.ok) throw new Error(`the agent said ${response.status}`);
    const started = (await response.json()) as Started;
    sessionId = started.id;

    setStatus("connecting");
    // `?transport=websocket` runs the WebSocket fallback: the browser is told
    // it has no WebTransport, and the dev relay's plain-HTTP listener carries
    // the socket. For the headless latency run.
    const websocket = new URLSearchParams(location.search).get("transport") === "websocket";
    if (websocket) Reflect.deleteProperty(globalThis, "WebTransport");
    session = await Session.connect({
      url: websocket ? started.relay.replace(/^https:/, "http:") : started.relay,
      onTransport: (info) => {
        results.transport = info.transport;
      },
      certificateFingerprint: await fingerprint(started.relay),
    });
    const me = session.publish(`${started.root}/u-me`);
    const stream = await navigator.mediaDevices.getUserMedia({
      audio: { echoCancellation: true, noiseSuppression: true, channelCount: 1 },
    });
    await me.publishMic(stream);

    const agent = await session.subscribe(`${started.root}/agent`);
    agent.onEvent(show);
    let lastFrameAt = Number.NEGATIVE_INFINITY;
    audio = agent.playAudio({
      onFrame: (frame) => {
        // A gap of 400 ms or more in the frames' arrival is a new reply.
        if (frame.receivedAt - lastFrameAt > 400) {
          results.replyStarts.push(frame.receivedAt + frame.playoutDelayMs);
        }
        lastFrameAt = frame.receivedAt;
      },
    });
    meter = setInterval(() => {
      if (!audio) return;
      results.audio = audio.stats();
      element("heard").textContent =
        `${results.audio.played} frames, peak ${results.audio.peakLevel.toFixed(2)}`;
    }, 100);
    stopButton.disabled = false;
    setStatus("running");
  } catch (error) {
    setStatus(`error: ${error instanceof Error ? error.message : String(error)}`);
    startButton.disabled = false;
  }
}

async function stop(): Promise<void> {
  stopButton.disabled = true;
  clearInterval(meter);
  audio?.close();
  audio = undefined;
  session?.close();
  session = undefined;
  if (sessionId) await fetch(`/api/stop/${sessionId}`, { method: "POST" });
  sessionId = undefined;
  setStatus("stopped");
  startButton.disabled = false;
}

startButton.onclick = () => void start();
stopButton.onclick = () => void stop();
