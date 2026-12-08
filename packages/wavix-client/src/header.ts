/** Opus is always carried at 48 kHz; header timestamps count these samples. */
export const SAMPLE_RATE = 48_000;

/** Encoded size of an {@link ObjectHeader}. */
export const HEADER_LEN = 8;

/** A 32-bit sequence and a 48 kHz timestamp, both big-endian. Mirrors `wavix-proto`. */
export interface ObjectHeader {
  sequence: number;
  timestamp: number;
}

export function encodeObject(header: ObjectHeader, payload: Uint8Array): Uint8Array {
  const out = new Uint8Array(HEADER_LEN + payload.byteLength);
  const view = new DataView(out.buffer);
  view.setUint32(0, header.sequence >>> 0);
  view.setUint32(4, header.timestamp >>> 0);
  out.set(payload, HEADER_LEN);
  return out;
}

export function decodeObject(object: Uint8Array): { header: ObjectHeader; payload: Uint8Array } {
  if (object.byteLength < HEADER_LEN) {
    throw new RangeError(`object too short: ${object.byteLength} bytes`);
  }
  const view = new DataView(object.buffer, object.byteOffset, object.byteLength);
  return {
    header: { sequence: view.getUint32(0), timestamp: view.getUint32(4) },
    payload: object.subarray(HEADER_LEN),
  };
}

/** Duration of one Opus frame. */
export const FRAME_MS = 20;

/** Video timestamps count a 90 kHz clock, so a 32-bit value covers about 13 hours. */
export const VIDEO_TIMESCALE = 90_000;

/** Encoded size of a {@link VideoHeader}. */
export const VIDEO_HEADER_LEN = 9;

const FLAG_KEY = 0b0000_0001;

/**
 * The header in front of every encoded frame of the `video` track: a 32-bit
 * sequence and a 90 kHz timestamp (big-endian), then one flags byte whose bit 0
 * is the key-frame flag (the other bits are reserved and sent as zero). Every
 * group starts with a key frame. Mirrors `wavix-proto`.
 */
export interface VideoHeader {
  sequence: number;
  timestamp: number;
  key: boolean;
}

export function encodeVideoObject(header: VideoHeader, payload: Uint8Array): Uint8Array {
  const out = new Uint8Array(VIDEO_HEADER_LEN + payload.byteLength);
  const view = new DataView(out.buffer);
  view.setUint32(0, header.sequence >>> 0);
  view.setUint32(4, header.timestamp >>> 0);
  view.setUint8(8, header.key ? FLAG_KEY : 0);
  out.set(payload, VIDEO_HEADER_LEN);
  return out;
}

export function decodeVideoObject(object: Uint8Array): {
  header: VideoHeader;
  payload: Uint8Array;
} {
  if (object.byteLength < VIDEO_HEADER_LEN) {
    throw new RangeError(`video object too short: ${object.byteLength} bytes`);
  }
  const view = new DataView(object.buffer, object.byteOffset, object.byteLength);
  return {
    header: {
      sequence: view.getUint32(0),
      timestamp: view.getUint32(4),
      key: (view.getUint8(8) & FLAG_KEY) !== 0,
    },
    payload: object.subarray(VIDEO_HEADER_LEN),
  };
}
