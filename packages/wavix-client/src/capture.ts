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
