import { useEffect, useState } from "react";
import { quantise, smooth } from "./levels";
import { useProvider } from "./provider";
import type { LevelSource } from "./types";

export interface AudioLevelOptions {
  /** Where to read from: `useVoiceSession().levels`. Default: the provider's session. */
  session?: { level(source: LevelSource): number };
  /** Set false to stop the animation loop (a hidden panel). Default true. */
  enabled?: boolean;
  /** Time constant of the fall, in ms (default 120); a rise is never delayed. */
  releaseMs?: number;
}

/**
 * The microphone's or the agent's level as a number from 0 to 1, refreshed on
 * every animation frame. A rise follows at once and a fall slowly, and a
 * render happens only when the level moved by 0.01 or more, so a bar or a
 * canvas visualizer can use it as is.
 */
export function useAudioLevel(source: LevelSource, options: AudioLevelOptions = {}): number {
  const provider = useProvider();
  const reader = options.session ?? provider?.controller;
  const enabled = options.enabled !== false;
  const releaseMs = options.releaseMs ?? 120;
  const [level, setLevel] = useState(0);

  useEffect(() => {
    if (!reader || !enabled) {
      setLevel(0);
      return;
    }
    let frame = 0;
    let previous = 0;
    let shown = 0;
    let last = performance.now();
    const tick = (now: number) => {
      previous = smooth(previous, reader.level(source), now - last, releaseMs);
      last = now;
      const next = quantise(previous);
      if (next !== shown) {
        shown = next;
        setLevel(next);
      }
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => {
      cancelAnimationFrame(frame);
      setLevel(0);
    };
  }, [reader, source, enabled, releaseMs]);

  return level;
}
