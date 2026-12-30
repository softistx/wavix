import type { ConnectOptions, ReceivedFrame, Session } from "@softistx/wavix-client";

export interface BrowserClientOptions {
  /** How long to wait for the agent to appear in the room (default 15 000 ms). */
  agentTimeoutMs?: number;
  /** `getUserMedia` constraints for the microphone (echo cancellation stays on by default). */
  audio?: MediaTrackConstraints;
  /** Called for every frame of the agent's voice as it arrives, e.g. to time a reply's start. */
  onFrame?: (frame: ReceivedFrame) => void;
}

/** What the browser client needs of a `Session`; a seam for tests. */
export type SessionLike = Pick<Session, "info" | "closed" | "publish" | "subscribe" | "close">;

export interface BrowserClientDeps {
  connect(options: ConnectOptions): Promise<SessionLike>;
}
