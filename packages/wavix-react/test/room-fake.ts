import type {
  RoomClient,
  RoomConnection,
  RoomConnectRequest,
  RoomCredentials,
  RoomHandlers,
  RoomMedia,
} from "../src/room-types";
import { RoomSessionError } from "../src/room-types";

export class FakeRoomMedia implements RoomMedia {
  released = false;
  release() {
    this.released = true;
  }
}

export class FakeRoomConnection implements RoomConnection {
  readonly transport = { transport: "webtransport", connectMs: 12 } as const;
  closed = false;
  keptMedia: boolean | undefined;
  muted = false;
  subscriptions: readonly string[] = [];
  voices = new Map<string, number>();
  local = 0;
  speaker: string | undefined;
  canvases = new Map<string, HTMLCanvasElement | null>();
  constructor(
    readonly credentials: RoomCredentials,
    readonly handlers: RoomHandlers,
    readonly media: FakeRoomMedia,
    readonly publishing: boolean,
    public sharing = false,
    public cameraOn = false,
  ) {}
  /** Calls to `setCamera`, in order. */
  cameraCalls: boolean[] = [];
  /** Makes the next `setCamera(true)` throw this. */
  cameraFailure: Error | undefined;
  readonly preview = {} as MediaStream;
  get cameraAllowed() {
    return Boolean(this.credentials.me);
  }
  async setCamera(on: boolean) {
    this.cameraCalls.push(on);
    if (on && this.cameraFailure) throw this.cameraFailure;
    this.cameraOn = on;
  }
  localPreview() {
    return this.cameraOn ? this.preview : undefined;
  }
  /** Calls to `setScreen`, in order. */
  screenCalls: boolean[] = [];
  /** Makes the next `setScreen(true)` throw this. */
  screenFailure: Error | undefined;
  get screenAllowed() {
    return Boolean(this.credentials.screen);
  }
  async setScreen(on: boolean) {
    this.screenCalls.push(on);
    if (on && this.screenFailure) throw this.screenFailure;
    this.sharing = on;
  }
  setSubscriptions(names: readonly string[]) {
    this.subscriptions = names;
  }
  async setPublishing(_on: boolean) {}
  setMuted(muted: boolean) {
    this.muted = muted;
  }
  localLevel() {
    return this.local;
  }
  levels() {
    return new Map(this.voices);
  }
  activeSpeaker() {
    return this.speaker;
  }
  setCanvas(name: string, canvas: HTMLCanvasElement | null) {
    this.canvases.set(name, canvas);
  }
  close(keepMedia = false) {
    this.closed = true;
    this.keptMedia = keepMedia;
    if (!keepMedia) this.media.release();
  }
  drop(reason: Error | null) {
    this.handlers.onClosed(reason);
  }
}

/** A `RoomClient` that records what the controller asks and lets a test steer it. */
export class FakeRoomClient implements RoomClient {
  readonly connections: FakeRoomConnection[] = [];
  readonly medias: FakeRoomMedia[] = [];
  readonly requests: RoomConnectRequest[] = [];
  /** Errors for the next `connect` calls, taken in order (`undefined` lets one through). */
  failures: (Error | undefined)[] = [];

  get last(): FakeRoomConnection {
    const last = this.connections.at(-1);
    if (!last) throw new Error("no connection yet");
    return last;
  }

  async connect(
    getCredentials: () => Promise<RoomCredentials>,
    handlers: RoomHandlers,
    request: RoomConnectRequest,
  ): Promise<RoomConnection> {
    this.requests.push(request);
    const failure = this.failures.shift();
    if (failure) throw failure;
    const credentials = await getCredentials();
    if (request.publish && !credentials.me) {
      throw new RoomSessionError("publish-refused", "the token has no publish grant");
    }
    let media = request.reuse as FakeRoomMedia | undefined;
    if (!media) {
      media = new FakeRoomMedia();
      this.medias.push(media);
    }
    const connection = new FakeRoomConnection(
      credentials,
      handlers,
      media,
      request.microphone,
      request.screen,
      request.camera,
    );
    this.connections.push(connection);
    return connection;
  }
}

export const roomCredentials = (n: number, me?: string, screen?: string): RoomCredentials => ({
  url: "https://relay.example/wavix/pilot/r-1",
  token: { webtransport: `wt-${n}`, websocket: `ws-${n}` },
  ...(me ? { me } : {}),
  ...(screen ? { screen } : {}),
});
