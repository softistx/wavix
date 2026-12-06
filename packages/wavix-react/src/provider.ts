import {
  createContext,
  createElement,
  type ReactNode,
  useCallback,
  useContext,
  useMemo,
  useRef,
  useState,
} from "react";
import type { VoiceController } from "./controller";
import type { VoiceClient } from "./types";

export interface ProviderValue {
  client: VoiceClient | undefined;
  /** The session `useVoiceSession` registered, for `useAudioLevel` elsewhere in the tree. */
  controller: VoiceController | undefined;
  /**
   * Makes `controller` the provider's session and returns the function that
   * releases it. Throws when another `useVoiceSession` already holds the provider.
   */
  register(controller: VoiceController): () => void;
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
  const [controller, setController] = useState<VoiceController | undefined>(undefined);
  const owner = useRef<VoiceController | undefined>(undefined);
  const register = useCallback((next: VoiceController) => {
    if (owner.current && owner.current !== next) {
      throw new Error(
        "wavix: a VoiceSessionProvider serves one useVoiceSession; give each session its own provider",
      );
    }
    owner.current = next;
    setController(next);
    return () => {
      if (owner.current !== next) return;
      owner.current = undefined;
      setController(undefined);
    };
  }, []);
  const value = useMemo<ProviderValue>(
    () => ({ client, controller, register }),
    [client, controller, register],
  );
  return createElement(VoiceSessionContext.Provider, { value }, children);
}

export function useProvider(): ProviderValue | undefined {
  return useContext(VoiceSessionContext);
}
