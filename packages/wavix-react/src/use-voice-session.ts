import { useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { createBrowserClient } from "./browser-client";
import { createVoiceController, type VoiceController } from "./controller";
import { useProvider } from "./provider";
import type { VoiceClient, VoiceSessionOptions, VoiceSnapshot } from "./types";

export interface VoiceSession extends VoiceSnapshot {
  /** Starts the session. Call it from a click: the browser lets audio start only after a gesture. */
  start(): Promise<void>;
  /** Ends it and releases the microphone. */
  end(): void;
  setMuted(muted: boolean): void;
  toggleMute(): void;
  /** Reads the levels; pass it to `useAudioLevel` outside a `VoiceSessionProvider`. */
  levels: Pick<VoiceController, "level" | "playoutStats">;
}

let shared: VoiceClient | undefined;
const browserClient = () => {
  shared ??= createBrowserClient();
  return shared;
};

/**
 * One voice session: state, transcript and reply text, mute, end. `getSession`
 * is called for every connection attempt (a token is single use) as
 * `getSession({ reconnect, previous })`: start the agent on the first call and,
 * when `reconnect` is true, mint a fresh user token for the same room.
 * A `VoiceSessionProvider` serves one session; a second `useVoiceSession`
 * below the same provider throws.
 */
export function useVoiceSession(options: VoiceSessionOptions): VoiceSession {
  const provider = useProvider();
  const providerClient = provider?.client;
  const register = provider?.register;
  const [controller] = useState(() =>
    createVoiceController(options, () => providerClient ?? browserClient()),
  );
  const snapshot = useSyncExternalStore(
    controller.subscribe,
    controller.getSnapshot,
    controller.getSnapshot,
  );

  useEffect(() => {
    controller.configure(options);
  });

  const autoStart = options.autoStart === true;
  useEffect(() => {
    const unregister = register?.(controller);
    if (autoStart) void controller.start();
    return () => {
      controller.release();
      unregister?.();
    };
  }, [controller, register, autoStart]);

  return useMemo(
    () => ({
      ...snapshot,
      start: controller.start,
      end: controller.end,
      setMuted: controller.setMuted,
      toggleMute: controller.toggleMute,
      levels: controller,
    }),
    [snapshot, controller],
  );
}
