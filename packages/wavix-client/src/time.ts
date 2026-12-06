import * as Moq from "@moq/net";
import { SAMPLE_RATE } from "./header";

export function audioTimescale(): Moq.Time.Timescale {
  return Moq.Time.Timescale(SAMPLE_RATE);
}

export function audioTimestamp(samples: number): Moq.Time.Timestamp {
  return new Moq.Time.Timestamp(samples, audioTimescale());
}
