# 0005. Speech models behind ports, ONNX on CPU by default

- Status: accepted (2026-12-06)

## Context

The agent needs voice activity detection, streaming speech to text and
text to speech on a CPU-only VPS, in French and English for the pilot app.
Facts checked on 2026-12-06: Parakeet TDT 0.6B v3 covers 25 European languages
including French (CC BY 4.0, community ONNX exports, chunked streaming);
Moonshine's speech-to-text languages do not include French; Kokoro-82M v1.0
has a single French voice graded B- (under 11 h of data).

## Decision

- Three Rust traits: `Vad`, `SpeechToText` (partials and final), `TextToSpeech`
  (PCM by sentence). The pipeline never names a model.
- Default adapters: Silero VAD and Parakeet TDT 0.6B v3 (int8, chunked) on ONNX
  Runtime CPU. A Moonshine adapter would be an English-only STT option; it is **not in v0**
  (no adapter exists, the port only leaves room for it).
- Text to speech is chosen per language: **Piper (its ONNX voices, in process) is the default
  for French**, **Kokoro-82M v1.0 (ONNX) for English**, both behind
  `TextToSpeech` and both shipped in v0, because Kokoro's only French voice is
  weak.
- Model files are pinned by SHA-256 and fetched at build or first start.
- The agent runs no LLM: what to say comes from the application's brain port
  (HTTP POST, SSE text).

## Consequences

- A better model (a French TTS, a native streaming STT) is one adapter, not a
  pipeline change.
- The agent's memory and CPU are dominated by Parakeet; its compose limit is
  sized for it (2 CPU, 2 GB) and concurrent sessions are capped.
