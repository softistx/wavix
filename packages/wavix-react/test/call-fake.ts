import type {
  CallClient,
  CallConnection,
  CallCredentials,
  CallHandlers,
  CallMedia,
} from "../src/call-types";

export class FakeMedia implements CallMedia {
  released = false;
  /** A screen capture is held, as the browser client keeps one across a reconnect. */
  screen = false;
  release() {
    this.released = true;
    this.screen = false;
  }
  stopScreen() {
    this.screen = false;
  }
}

export class FakeCallConnection implements CallConnection {
  readonly transport = { transport: "webtransport", connectMs: 12 } as const;
  muted = false;
  closed = false;
  keptMedia: boolean | undefined;
  local = 0;
  remote = 0;
  constructor(
    readonly credentials: CallCredentials,
    readonly handlers: CallHandlers,
    readonly media: FakeMedia,
  ) {
    this.sharing = media.screen && Boolean(credentials.screen);
  }
  sharing: boolean;
  get screenAllowed() {
    return Boolean(this.credentials.screen);
  }
  /** Calls of `setScreen`, in order. */
  screenCalls: { on: boolean; audio: boolean }[] = [];
  /** Rejects the next `setScreen(true)` with this error. */
  screenFailure: Error | undefined;
  /** Holds the next `setScreen(true)`, as an open picker does. */
  picker: Promise<void> | undefined;
  screenCanvas: HTMLCanvasElement | null | undefined;
  async setScreen(on: boolean, options?: { audio?: boolean }) {
    this.screenCalls.push({ on, audio: options?.audio === true });
    if (!on) {
      this.sharing = false;
      this.media.screen = false;
      return;
    }
    if (this.picker) await this.picker;
    const failure = this.screenFailure;
    this.screenFailure = undefined;
    if (failure) throw failure;
    this.sharing = true;
    this.media.screen = true;
  }
  setRemoteScreenCanvas(canvas: HTMLCanvasElement | null) {
    this.screenCanvas = canvas;
  }
  setMuted(muted: boolean) {
    this.muted = muted;
  }
  camera = false;
  /** Calls of `setCamera`, in order. */
  cameraCalls: boolean[] = [];
  /** Rejects the next `setCamera(true)` with this error. */
  cameraFailure: Error | undefined;
  canvas: HTMLCanvasElement | null | undefined;
  readonly preview = { id: "preview" } as unknown as MediaStream;
  async setCamera(on: boolean) {
    this.cameraCalls.push(on);
    if (on && this.cameraFailure) {
      const failure = this.cameraFailure;
      this.cameraFailure = undefined;
      throw failure;
    }
    this.camera = on;
  }
  localPreview() {
    return this.camera ? this.preview : undefined;
  }
  setRemoteCanvas(canvas: HTMLCanvasElement | null) {
    this.canvas = canvas;
  }
  peerCamera(on: boolean) {
    this.handlers.onPeerCamera?.(on);
  }
  cameraStops(error: Error) {
    this.handlers.onCameraError?.({ code: "camera-unavailable", message: error.message });
  }
  localLevel() {
    return this.local;
  }
  remoteLevel() {
    return this.remote;
  }
  close(keepMedia = false) {
    this.closed = true;
    this.keptMedia = keepMedia;
    if (!keepMedia) this.media.release();
  }
  /** The other person's broadcast is announced and playing. */
  peerJoins() {
    this.handlers.onPeerJoined();
  }
  /** The other person's broadcast ended (they hung up or crashed). */
  peerLeaves() {
    this.handlers.onPeerLeft();
  }
  /** The relay dropped the connection. */
  drop(reason: Error | null) {
    this.handlers.onClosed(reason);
  }
  timeout() {
    this.handlers.onPeerTimeout();
  }
}

/** A `CallClient` that records what the controller asks and lets a test steer it. */
export class FakeCallClient implements CallClient {
  readonly connections: FakeCallConnection[] = [];
  readonly medias: FakeMedia[] = [];
  /** The `reuse` argument of each `connect` call. */
  readonly reused: (CallMedia | undefined)[] = [];
  /** Errors for the next `connect` calls, taken in order (`undefined` lets one through). */
  failures: (Error | undefined)[] = [];
  /** Holds the next `connect` until released, to test ending mid-connection. */
  gate: Promise<void> | undefined;
  /** Called right after a connection is made, before `connect` resolves. */
  onConnect: ((connection: FakeCallConnection) => void) | undefined;

  get last(): FakeCallConnection {
    const last = this.connections.at(-1);
    if (!last) throw new Error("no connection yet");
    return last;
  }

  async connect(
    getCredentials: () => Promise<CallCredentials>,
    handlers: CallHandlers,
    reuse?: CallMedia,
  ): Promise<CallConnection> {
    this.reused.push(reuse);
    const failure = this.failures.shift();
    if (failure) throw failure;
    const credentials = await getCredentials();
    if (this.gate) await this.gate;
    let media = reuse as FakeMedia | undefined;
    if (!media) {
      media = new FakeMedia();
      this.medias.push(media);
    }
    const connection = new FakeCallConnection(credentials, handlers, media);
    this.connections.push(connection);
    this.onConnect?.(connection);
    return connection;
  }
}

export const callCredentials = (n: number): CallCredentials => ({
  url: "https://relay.example/wavix/pilot/c-1",
  token: { webtransport: `wt-${n}`, websocket: `ws-${n}` },
  me: "u-a",
  peer: "u-b",
});

export const tick = (ms = 0) => new Promise<void>((resolve) => setTimeout(resolve, ms));
