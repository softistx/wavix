import * as Moq from "@moq/net";
import { SAMPLE_RATE, VIDEO_TIMESCALE } from "./header";

export function audioTimescale(): Moq.Time.Timescale {
  return Moq.Time.Timescale(SAMPLE_RATE);
}

export function audioTimestamp(samples: number): Moq.Time.Timestamp {
  return new Moq.Time.Timestamp(samples, audioTimescale());
}

export function videoTimescale(): Moq.Time.Timescale {
  return Moq.Time.Timescale(VIDEO_TIMESCALE);
}

export function videoTimestamp(ticks: number): Moq.Time.Timestamp {
  return new Moq.Time.Timestamp(ticks, videoTimescale());
}
