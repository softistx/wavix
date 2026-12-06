import type { WavixEvent } from "@softistx/wavix-client";
import type { VoiceClient, VoiceConnection, VoiceCredentials, VoiceHandlers } from "../src/types";

export class FakeConnection implements VoiceConnection {
  readonly transport = { transport: "webtransport", connectMs: 12 } as const;
  muted = false;
  closed = false;
  mic = 0;
  agent = 0;
  constructor(
    readonly credentials: VoiceCredentials,
    readonly handlers: VoiceHandlers,
  ) {}
  setMuted(muted: boolean) {
    this.muted = muted;
  }
  micLevel() {
    return this.mic;
  }
  agentLevel() {
    return this.agent;
  }
  close() {
    this.closed = true;
  }
  /** What the agent publishes. */
  emit(event: WavixEvent) {
    this.handlers.onEvent(event);
  }
  /** The agent's broadcast ended (it left or crashed). */
  agentLeft() {
    this.handlers.onAgentLeft();
  }
  /** The relay dropped the connection. */
  drop(reason: Error | null) {
    this.handlers.onClosed(reason);
  }
}

/** A `VoiceClient` that records what the controller asks and lets a test steer it. */
export class FakeClient implements VoiceClient {
  readonly connections: FakeConnection[] = [];
  /** Errors for the next `connect` calls, taken in order (`undefined` lets one through). */
  failures: (Error | undefined)[] = [];
  /** Holds the next `connect` until released, to test ending mid-connection. */
  gate: Promise<void> | undefined;

  get last(): FakeConnection {
    const last = this.connections.at(-1);
    if (!last) throw new Error("no connection yet");
    return last;
  }

  async connect(
    getCredentials: () => Promise<VoiceCredentials>,
    handlers: VoiceHandlers,
  ): Promise<VoiceConnection> {
    const failure = this.failures.shift();
    if (failure) throw failure;
    const credentials = await getCredentials();
    if (this.gate) await this.gate;
    const connection = new FakeConnection(credentials, handlers);
    this.connections.push(connection);
    return connection;
  }
}

export const credentials = (n: number): VoiceCredentials => ({
  url: "https://relay.example/wavix/pilot/room-1",
  token: { webtransport: `wt-${n}`, websocket: `ws-${n}` },
  user: "u-1",
});

export const tick = (ms = 0) => new Promise<void>((resolve) => setTimeout(resolve, ms));
