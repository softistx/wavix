import { SAMPLE_RATE } from "./header";

/** Samples in one 20 ms Opus frame at 48 kHz. */
export const FRAME_SAMPLES = (SAMPLE_RATE * 20) / 1000;

/**
 * Turns the blocks an `AudioWorklet` hands over (128 samples at the audio
 * context's rate) into 20 ms frames at 48 kHz, ready for the Opus encoder.
 * When the context runs at another rate the samples are resampled linearly.
 * Linear interpolation has no low-pass filter: when downsampling (a 96 kHz
 * context to 48 kHz) content above the new Nyquist frequency aliases into the
 * band, and upsampling images it. Speech is mostly well below 8 kHz, so the
 * effect is small for this use; it is not a general-purpose resampler.
 * Pure, so it is tested without an audio device.
 */
export class FrameAssembler {
  readonly #ratio: number;
  /** Position of the next output sample in the input, counted from `#prev`. */
  #pos = 0;
  #prev: number | undefined;
  #pending: Float32Array<ArrayBuffer> = new Float32Array(0);

  constructor(inputRate: number) {
    if (!(inputRate > 0)) throw new RangeError("inputRate must be positive");
    this.#ratio = inputRate / SAMPLE_RATE;
  }

  /** Adds one input block; returns the complete frames it finished (usually none or one). */
  push(block: Float32Array): Float32Array<ArrayBuffer>[] {
    const samples = this.#ratio === 1 ? Float32Array.from(block) : this.#resample(block);
    const joined = new Float32Array(this.#pending.length + samples.length);
    joined.set(this.#pending);
    joined.set(samples, this.#pending.length);
    const frames: Float32Array<ArrayBuffer>[] = [];
    let offset = 0;
    while (joined.length - offset >= FRAME_SAMPLES) {
      frames.push(joined.slice(offset, offset + FRAME_SAMPLES));
      offset += FRAME_SAMPLES;
    }
    this.#pending = joined.slice(offset);
    return frames;
  }

  #resample(block: Float32Array): Float32Array<ArrayBuffer> {
    if (block.length === 0) return new Float32Array(0);
    const first = this.#prev ?? block[0] ?? 0;
    const source = new Float32Array(block.length + 1);
    source[0] = first;
    source.set(block, 1);
    const out: number[] = [];
    let pos = this.#pos;
    while (Math.floor(pos) + 1 < source.length) {
      const i = Math.floor(pos);
      const fraction = pos - i;
      out.push((source[i] ?? 0) * (1 - fraction) + (source[i + 1] ?? 0) * fraction);
      pos += this.#ratio;
    }
    this.#prev = source[source.length - 1];
    this.#pos = pos - (source.length - 1);
    return Float32Array.from(out);
  }
}

/** The part of a WebCodecs `AudioData` that {@link downmix} reads. */
export interface PlanarSource {
  readonly numberOfChannels: number;
  readonly numberOfFrames: number;
  copyTo(destination: Float32Array, options: { planeIndex: number; format: "f32-planar" }): void;
}

/**
 * The mean of every channel of `data`, as one block of f32 samples at the
 * data's own rate. A capture track may hand over stereo (or more) whatever
 * the constraints asked; the Opus encoder takes mono.
 */
export function downmix(data: PlanarSource): Float32Array<ArrayBuffer> {
  const frames = data.numberOfFrames;
  const channels = Math.max(1, data.numberOfChannels);
  const mono = new Float32Array(frames);
  data.copyTo(mono, { planeIndex: 0, format: "f32-planar" });
  if (channels === 1) return mono;
  const plane = new Float32Array(frames);
  for (let c = 1; c < channels; c++) {
    data.copyTo(plane, { planeIndex: c, format: "f32-planar" });
    for (let i = 0; i < frames; i++) mono[i] = (mono[i] ?? 0) + (plane[i] ?? 0);
  }
  for (let i = 0; i < frames; i++) mono[i] = (mono[i] ?? 0) / channels;
  return mono;
}

/** The worklet's code: it copies each mono input block to the main thread. */
export const CAPTURE_WORKLET_SOURCE = `
class WavixCapture extends AudioWorkletProcessor {
  process(inputs) {
    const channel = inputs[0] && inputs[0][0];
    if (channel) {
      const copy = channel.slice();
      this.port.postMessage(copy, [copy.buffer]);
    }
    return true;
  }
}
registerProcessor("wavix-capture", WavixCapture);
`;
