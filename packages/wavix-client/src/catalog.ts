import { SAMPLE_RATE } from "./header";

/** The `audio` entry of a participant's catalog. */
export interface AudioCatalogEntry {
  codec: string;
  sampleRate: number;
  channels: number;
}

/** The `video` entry: the encoder's codec string and the frame size and rate. */
export interface VideoCatalogEntry {
  codec: string;
  width: number;
  height: number;
  fps: number;
}

/**
 * What a participant publishes, from its `catalog` track. A track that is
 * absent is not published: a person with the camera off has no `video`.
 * Mirrors `wavix-proto`'s `Catalog`; unknown entries (the agent's `events`)
 * are ignored here.
 */
export interface Catalog {
  audio?: AudioCatalogEntry;
  video?: VideoCatalogEntry;
}

/** The audio entry every person publishes. */
export const AUDIO_ENTRY: AudioCatalogEntry = {
  codec: "opus",
  sampleRate: SAMPLE_RATE,
  channels: 1,
};

const isRecord = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const posInt = (v: unknown): v is number => typeof v === "number" && Number.isInteger(v) && v > 0;

function video(value: unknown): VideoCatalogEntry | undefined {
  if (!isRecord(value)) return undefined;
  const { codec, width, height, fps } = value;
  if (typeof codec !== "string" || !posInt(width) || !posInt(height) || !posInt(fps)) {
    return undefined;
  }
  return { codec, width, height, fps };
}

function audio(value: unknown): AudioCatalogEntry | undefined {
  if (!isRecord(value)) return undefined;
  const { codec, sampleRate, channels } = value;
  if (typeof codec !== "string" || !posInt(sampleRate) || !posInt(channels)) return undefined;
  return { codec, sampleRate, channels };
}

/** Reads a catalog frame; an entry that is malformed counts as absent. */
export function parseCatalog(value: unknown): Catalog | undefined {
  if (!isRecord(value)) return undefined;
  const a = audio(value.audio);
  const v = video(value.video);
  return { ...(a ? { audio: a } : {}), ...(v ? { video: v } : {}) };
}
