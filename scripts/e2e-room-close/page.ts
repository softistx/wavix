/**
 * The page side of scripts/e2e-room-close-browser.ts: one person of a room,
 * driven through `window.wavixRoom`. MODE picks how much of the stack runs,
 * to bisect a crash on a relay-side close.
 */
import { Session } from "../../packages/wavix-client/src";
import {
  createRoomBrowserClient,
  createRoomController,
} from "../../packages/wavix-react/src/index";

type Mint = (input: { publish: boolean }) => Promise<{
  url: string;
  token: { webtransport: string; websocket: string };
  certificateFingerprint: string;
  me?: string;
}>;

const log = (line: string) => console.log(`${performance.now().toFixed(0)}ms ${line}`);
const w = window as unknown as {
  wavixMint: Mint;
  wavixRoom: unknown;
};
const query = new URLSearchParams(location.search);
const report = { state: "idle", reconnects: 0, transport: "", error: "" };

/** The whole stack: useRoom's controller. */
function controller(publish: boolean, peers: string[], camera = false): void {
  const room = createRoomController(
    {
      getCredentials: async (request) => {
        log(`getCredentials reconnect=${request.reconnect}`);
        return w.wavixMint({ publish: request.publish });
      },
    },
    () =>
      // Bisection knob: `?cameraopts` configures a camera that is never started.
      createRoomBrowserClient(
        query.has("cameraopts") ? { camera: { width: 640, height: 360, frameRate: 15 } } : {},
      ),
  );
  room.subscribe(() => {
    const s = room.getSnapshot();
    if (s.state !== report.state) log(`state ${s.state}${s.error ? ` ${s.error.code}` : ""}`);
    report.state = s.state;
    report.reconnects = s.reconnects;
    report.transport = s.transport?.transport ?? "";
    report.error = s.error?.message ?? "";
  });
  room.setSubscriptions(peers);
  // Bisection knob: `?meters` reads the level meters on every animation frame
  // while live, as `useRoom` does.
  if (query.has("meters")) {
    const tick = () => {
      if (room.getSnapshot().state === "live") {
        room.localLevel();
        room.levels();
        room.activeSpeaker();
      }
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  }
  void room
    .join()
    .then(() => (publish ? room.setPublishing(true) : undefined))
    .then(() => (camera ? room.setCamera(true) : undefined))
    .catch((error: unknown) => log(`start failed ${String(error)}`));
  // Bisection knob: `?nocanvas` subscribes without drawing (no video decoder).
  if (query.has("nocanvas")) return;
  for (const name of peers) {
    const canvas = document.createElement("canvas");
    document.body.append(canvas);
    room.attachCanvas(name, canvas);
    // Bisection knob: `?screencanvas` also binds the peer's screen, as `room.screenRef` does.
    if (query.has("screencanvas")) {
      const screen = document.createElement("canvas");
      document.body.append(screen);
      room.attachScreenCanvas(name, screen);
    }
  }
}

/** A bare session: no room, no media. */
async function bare(): Promise<void> {
  const creds = await w.wavixMint({ publish: false });
  const session = await Session.connect({
    url: creds.url,
    token: creds.token,
    certificateFingerprint: creds.certificateFingerprint,
  });
  report.transport = session.transport;
  report.state = "live";
  log("bare live");
  void session.closed.then((reason) => {
    log(`bare closed ${reason?.message ?? "null"}`);
    report.state = "closed";
    session.close();
    log("bare close() returned");
  });
}

/**
 * A Session that publishes synthetic audio and video bytes (no capture, no
 * WebCodecs) and reconnects 500 ms after each close: isolates the transport.
 */
async function synthetic(): Promise<void> {
  for (;;) {
    const creds = await w.wavixMint({ publish: true });
    const session = await Session.connect({
      url: creds.url,
      token: creds.token,
      certificateFingerprint: creds.certificateFingerprint,
    });
    const local = session.publish(creds.me ?? "u-synthetic");
    local.setVideo({ codec: "avc1.42E01F", width: 320, height: 240, fps: 30 });
    let sequence = 0;
    let audio = 0;
    const video = setInterval(() => {
      const payload = new Uint8Array(sequence % 30 === 0 ? 12_000 : 3_000);
      local.writeVideo({ sequence, timestamp: sequence * 3000, key: sequence % 30 === 0 }, payload);
      sequence += 1;
    }, 33);
    const voice = setInterval(() => {
      local.writeAudio({ sequence: audio, timestamp: audio * 960 }, new Uint8Array(80));
      audio += 1;
    }, 20);
    report.transport = session.transport;
    report.state = "live";
    log("synthetic live");
    await session.closed;
    report.state = "closed";
    clearInterval(video);
    clearInterval(voice);
    local.close();
    session.close();
    log("synthetic closed");
    report.reconnects += 1;
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
}

w.wavixRoom = {
  report,
  controller,
  bare,
  synthetic: () =>
    void synthetic().catch((error: unknown) => log(`synthetic failed ${String(error)}`)),
};
