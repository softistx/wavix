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
