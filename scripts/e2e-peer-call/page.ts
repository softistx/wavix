/**
 * The page side of scripts/e2e-peer-call-browser.ts: one person of a call,
 * driven through `window.wavixPeer`. It runs `Session.connect`, then
 * `PeerCall.join` and `PeerCall.waitForPeer`, exactly as `useCall` does.
 */
import { PeerCall, Session } from "../../packages/wavix-client/src";
import {
  createCallBrowserClient,
  createCallController,
} from "../../packages/wavix-react/src/index";

interface Report {
  state: "idle" | "connecting" | "waiting-peer" | "live" | "failed";
  transport?: string;
  error?: string;
  frames: number;
}

const report: Report = { state: "idle", frames: 0 };

async function call(input: {
  url: string;
  fingerprint: string;
  token: { webtransport: string; websocket: string } | string;
  me: string;
  peer: string;
}): Promise<void> {
  try {
    report.state = "connecting";
    const session = await Session.connect({
      url: input.url,
      certificateFingerprint: input.fingerprint,
      token: input.token,
    });
    report.transport = session.transport;
    const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
    const playoutContext = new AudioContext({ sampleRate: 48_000 });
    const captureContext = new AudioContext();
    const call = await PeerCall.join(session, {
      root: "",
      me: input.me,
      peer: input.peer,
      stream,
      playoutContext,
      captureContext,
      onFrame: () => {
        report.frames += 1;
      },
      onError: (error) => {
        report.error = `mic: ${error.message}`;
      },
    });
    report.state = "waiting-peer";
    await call.waitForPeer(AbortSignal.timeout(20_000));
    report.state = "live";
  } catch (error) {
    report.state = "failed";
    report.error = error instanceof Error ? error.message : String(error);
  }
}

/**
 * The same person through what an app runs: `useCall`'s controller over
 * `createCallBrowserClient` (credentials as an app's API returns them).
 * `frames` stays 0: the controller does not expose them, so "live" is the check.
 */
function callThroughController(input: {
  url: string;
  fingerprint: string;
  token: { webtransport: string; websocket: string } | string;
  me: string;
  peer: string;
}): void {
  const controller = createCallController(
    {
      getCredentials: async () => ({
        url: input.url,
        token: input.token,
        certificateFingerprint: input.fingerprint,
        me: input.me,
        peer: input.peer,
      }),
      reconnect: false,
    },
    // Headless Chromium's fake microphone refuses the audio processing
    // constraints (NotReadableError). With processing off it delivers 44.1 kHz
    // stereo, as some real devices do: the encoder must still get 48 kHz mono
    // (before the fix it failed and the call stayed at "waiting-peer").
    () => createCallBrowserClient({ audio: { echoCancellation: false, noiseSuppression: false } }),
  );
  const sync = () => {
    const snapshot = controller.getSnapshot();
    report.state =
      snapshot.state === "live" ||
      snapshot.state === "waiting-peer" ||
      snapshot.state === "connecting"
        ? snapshot.state
        : snapshot.state === "error"
          ? "failed"
          : report.state;
    if (snapshot.transport) report.transport = snapshot.transport.transport;
    if (snapshot.error) report.error = `${snapshot.error.code}: ${snapshot.error.message}`;
  };
  controller.subscribe(sync);
  void controller.join();
}

(
  window as unknown as {
    wavixPeer: {
      report: Report;
      call: typeof call;
      callThroughController: typeof callThroughController;
    };
  }
).wavixPeer = {
  report,
  call,
  callThroughController,
};
