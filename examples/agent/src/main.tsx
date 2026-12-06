import type { PlayoutStats, WavixEvent } from "@softistx/wavix-client";
import {
  createBrowserClient,
  type SessionRequest,
  useAudioLevel,
  useVoiceSession,
  type VoiceCredentials,
  VoiceSessionProvider,
} from "@softistx/wavix-react";
import { useRef, useState } from "react";
import { createRoot } from "react-dom/client";

/** What `dev.ts` (standing in for an application's back end) answers to `/api/start`. */
interface Started {
  id: string;
  /** The relay's https origin. */
  relay: string;
  /** `wavix/<app>/<room>`: where this room's broadcasts live in dev mode. */
  root: string;
}

/** Read by the headless run (and handy in the console). */
const results = {
  status: "idle",
  events: [] as (WavixEvent & { at: number })[],
  turns: 0,
  /** What the reply audio did on this side: frames played and how loud (see `PlayoutStats`). */
  audio: undefined as PlayoutStats | undefined,
  /** `performance.now()` (ms) when the first frame of each spoken reply is due to sound. */
  replyStarts: [] as number[],
  /** Every frame scheduled for playout: its reply's audio group and when it was scheduled. */
  frames: [] as { groupId: number; at: number }[],
  /** What the audio output held 60 ms after each `interrupted` event. */
  cuts: [] as { groupId: number; at: number; scheduledAfter: number }[],
  /** The transport that won the race (`webtransport` or `websocket`). */
  transport: undefined as string | undefined,
};
(window as unknown as { wavixAgent: typeof results }).wavixAgent = results;

let lastFrameAt = Number.NEGATIVE_INFINITY;
const client = createBrowserClient({
  onFrame: (frame) => {
    results.frames.push({ groupId: frame.groupId, at: performance.now() });
    // A gap of 400 ms or more in the frames' arrival is a new reply.
    if (frame.receivedAt - lastFrameAt > 400) {
      results.replyStarts.push(frame.receivedAt + frame.playoutDelayMs);
    }
    lastFrameAt = frame.receivedAt;
  },
});

async function fingerprint(relay: string): Promise<string> {
  const response = await fetch(new URL("/certificate.sha256", relay.replace(/^https:/, "http:")));
  if (!response.ok) throw new Error(`fingerprint request failed: ${response.status}`);
  return (await response.text()).trim();
}

/**
 * Asks the back end to start the agent in a fresh room. The hook calls it for
 * every connection attempt, so each one gets its own room and credentials.
 */
async function getSession(
  started: { current: Started | undefined },
  request: SessionRequest,
): Promise<VoiceCredentials> {
  // A reconnect keeps the agent and its room (only they are reused). The dev
  // relay mints and checks no token, so there is no grant to renew here; a
  // real backend returns fresh credentials with a new single-use token on
  // every call (see the voice-agent guide).
  let next = request.reconnect ? started.current : undefined;
  if (!next) {
    const response = await fetch("/api/start", { method: "POST" });
    if (!response.ok) throw new Error(`the agent said ${response.status}`);
    next = (await response.json()) as Started;
    started.current = next;
  }
  // `?transport=websocket` runs the WebSocket fallback: the browser is told
  // it has no WebTransport, and the dev relay's plain-HTTP listener carries
  // the socket. For the headless latency run.
  const websocket = new URLSearchParams(location.search).get("transport") === "websocket";
  if (websocket) Reflect.deleteProperty(globalThis, "WebTransport");
  return {
    url: websocket ? next.relay.replace(/^https:/, "http:") : next.relay,
    certificateFingerprint: await fingerprint(next.relay),
    root: next.root,
    user: "u-me",
  };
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

function Level({ source, label }: { source: "mic" | "agent"; label: string }) {
  const level = useAudioLevel(source);
  return (
    <meter
      aria-label={label}
      min={0}
      max={1}
      value={level}
      style={{ width: "10rem" }}
      data-source={source}
    />
  );
}

function statusText(state: string, error: string | undefined): string {
  if (state === "idle") return "idle";
  if (state === "connecting") return "connecting";
  if (state === "error") return `error: ${error ?? "unknown"}`;
  if (state === "ended") return "stopped";
  return "running";
}

function Agent() {
  const started = useRef<Started | undefined>(undefined);
  const readStats = useRef<() => PlayoutStats | undefined>(() => undefined);
  const [log, setLog] = useState<string[]>([]);
  const session = useVoiceSession({
    getSession: (request) => getSession(started, request),
    reconnect: false,
    onEvent: (event) => {
      const at = performance.now();
      results.events.push({ ...event, at });
      if (event.type === "interrupted") {
        const groupId = event.groupId;
        setTimeout(() => {
          const scheduledAfter = readStats.current()?.scheduled ?? -1;
          results.cuts.push({ groupId, at, scheduledAfter });
        }, 60);
      }
      if (event.type === "speech" && event.phase === "end" && event.turn) results.turns += 1;
      setLog((lines) => [...lines, describe(event)]);
    },
  });

  const active = !["idle", "ended", "error"].includes(session.state);
  results.status = statusText(session.state, session.error?.message);
  results.transport = session.transport?.transport;
  readStats.current = () => session.levels.playoutStats();
  results.audio = session.levels.playoutStats();
  const heard = results.audio
    ? `${results.audio.played} frames, peak ${results.audio.peakLevel.toFixed(2)}`
    : "none yet";

  const stop = async () => {
    const id = started.current?.id;
    session.end();
    started.current = undefined;
    if (id) await fetch(`/api/stop/${id}`, { method: "POST" });
  };

  const hearing = session.userSpeaking;
  const agent = !active
    ? "-"
    : hearing
      ? "hearing you"
      : session.state === "connecting"
        ? "-"
        : session.state;

  return (
    <>
      <h1>Wavix agent</h1>
      <p>Speak: the agent hears you, answers aloud, and reports each step.</p>
      <button id="start" type="button" disabled={active} onClick={() => void session.start()}>
        Start
      </button>
      <button id="stop" type="button" disabled={!active} onClick={() => void stop()}>
        Stop
      </button>
      <button
        type="button"
        disabled={!active}
        aria-pressed={session.muted}
        onClick={session.toggleMute}
      >
        {session.muted ? "Unmute" : "Mute"}
      </button>
      <dl>
        <dt>Status</dt>
        <dd id="status">{results.status}</dd>
        <dt>Agent</dt>
        <dd>
          <span id="state" data-speaking={String(hearing)}>
            {agent}
          </span>
        </dd>
        <dt>Turns heard</dt>
        <dd id="turns">{results.turns}</dd>
        <dt>You said</dt>
        <dd id="transcript">{session.transcript || "-"}</dd>
        <dt>Agent said</dt>
        <dd id="reply">{session.reply || "-"}</dd>
        <dt>Levels</dt>
        <dd>
          <Level source="mic" label="Your microphone" /> <Level source="agent" label="The agent" />
        </dd>
        <dt>Reply audio</dt>
        <dd id="heard">{heard}</dd>
      </dl>
      <h2>Events</h2>
      <ol id="log" aria-live="polite">
        {log.map((line, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: an append-only log
          <li key={index}>{line}</li>
        ))}
      </ol>
    </>
  );
}

const container = document.getElementById("root");
if (!container) throw new Error("missing #root");
createRoot(container).render(
  <VoiceSessionProvider client={client}>
    <Agent />
  </VoiceSessionProvider>,
);
