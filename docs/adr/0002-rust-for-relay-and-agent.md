# 0002. Rust for the relay and the voice agent

- Status: accepted (2026-12-06)

## Context

The relay forwards small packets at a steady rate under a 1 CPU / 512 MB
limit; the agent runs audio DSP and ONNX models with tight latency. The house
stack is Bun and TypeScript.

## Decision

- `wavix-relay`, `wavix-agent` and the shared `wavix-proto` are Rust crates in
  one cargo workspace under `crates/`.
- The application-facing libraries stay TypeScript under `packages/`
  (`@softistx/wavix-client`, `-server`, `-react`), published to npmjs.
- Shared wire types are defined in `wavix-proto` and mirrored in TypeScript,
  with JSON fixtures read by conformance specs in both languages.

## Consequences

- No garbage-collector pauses on the audio path; the MoQ reference
  implementation (`moq-net`) and ONNX Runtime bindings are native Rust.
- Two toolchains in one repository: the green bar runs cargo and bun steps on
  what a PR touches.
