import type { ConnectOptions, RoomSession, Session } from "@softistx/wavix-client";

export interface RoomBrowserClientOptions {
  /** `getUserMedia` constraints for the microphone (echo cancellation stays on by default). */
  audio?: MediaTrackConstraints;
  /** `getUserMedia` constraints for the camera (default: 1280x720 ideal, 24 fps, front camera). */
  camera?: MediaTrackConstraints;
  /** Most broadcasts played at once (default 64). */
  maxSubscriptions?: number;
}

/** What the room client needs of a `Session`; a seam for tests. */
export type RoomBrowserSession = RoomSession & Pick<Session, "info" | "closed">;

export interface RoomBrowserClientDeps {
  connect(options: ConnectOptions): Promise<RoomBrowserSession>;
}
