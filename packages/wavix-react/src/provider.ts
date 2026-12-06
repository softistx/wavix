import { createContext, createElement, type ReactNode, useContext, useMemo, useState } from "react";
import type { VoiceController } from "./controller";
import type { VoiceClient } from "./types";

export interface ProviderValue {
  client: VoiceClient | undefined;
  /** The session `useVoiceSession` registered, for `useAudioLevel` elsewhere in the tree. */
  controller: VoiceController | undefined;
  register(controller: VoiceController | undefined): void;
}

export const VoiceSessionContext = createContext<ProviderValue | undefined>(undefined);

export interface VoiceSessionProviderProps {
  /** Replaces the browser client, e.g. with a fake in tests or stories. */
  client?: VoiceClient;
  children?: ReactNode;
}

/**
 * Lets components below it share one voice session: `useVoiceSession` in one
 * place, `useAudioLevel("mic")` in a visualizer elsewhere, with no props between.
 */
export function VoiceSessionProvider({ client, children }: VoiceSessionProviderProps) {
  const [controller, register] = useState<VoiceController | undefined>(undefined);
  const value = useMemo<ProviderValue>(
    () => ({ client, controller, register }),
    [client, controller],
  );
  return createElement(VoiceSessionContext.Provider, { value }, children);
}

export function useProvider(): ProviderValue | undefined {
  return useContext(VoiceSessionContext);
}
