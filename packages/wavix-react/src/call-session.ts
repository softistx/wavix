import type { ConnectOptions, PeerSession, Session } from "@softistx/wavix-client";

export interface CallBrowserClientOptions {
  /** How long to wait for the other person to join (default 60 000 ms). */
  peerTimeoutMs?: number;
  /** `getUserMedia` constraints for the microphone (echo cancellation stays on by default). */
  audio?: MediaTrackConstraints;
  /** `getUserMedia` constraints for the camera (default: 1280x720 ideal, 24 fps, front camera). */
  camera?: MediaTrackConstraints;
}

/** What the call client needs of a `Session`; a seam for tests. */
export type CallSession = PeerSession & Pick<Session, "info" | "closed">;

export interface CallBrowserClientDeps {
  connect(options: ConnectOptions): Promise<CallSession>;
}
