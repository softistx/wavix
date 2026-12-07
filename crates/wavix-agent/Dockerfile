# The Wavix voice agent image. Build from the repository root:
#   docker build -f crates/wavix-agent/Dockerfile -t wavix-agent .
# Both base images are pinned by digest; bump them together with the relay's.
# The models are never baked in: mount them read-only at /models
# (scripts/fetch-models.ts fills a directory with them).

# Debian 13 (trixie), not 12: the prebuilt ONNX Runtime that `ort` links needs
# a libstdc++ newer than bookworm's (undefined `__cxa_call_terminate`).
FROM rust:1.100-trixie@sha256:81a87d0b3d296888fc77f27fa8cd09a17b211a77f029254cbd6e67d148ec4539 AS build
WORKDIR /src
RUN apt-get update \
 && apt-get install -y --no-install-recommends cmake \
 && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,sharing=locked \
    cargo build --release --locked -p wavix-agent \
 && cp target/release/wavix-agent /wavix-agent

# Not distroless: the Piper and Kokoro voices run the espeak-ng program.
FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates=20250419+deb13u1 \
      espeak-ng=1.52.0+dfsg-5 \
      espeak-ng-data=1.52.0+dfsg-5 \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --no-create-home --shell /usr/sbin/nologin wavix
COPY --from=build /wavix-agent /usr/local/bin/wavix-agent
USER 10001
# The control API (session requests, /health, /metrics). Keep it off the public internet.
EXPOSE 7451/tcp
ENV WAVIX_AGENT_LISTEN=0.0.0.0:7451 \
    WAVIX_AGENT_MODELS_DIR=/models
VOLUME ["/models"]
# The agent's own subcommand: no shell, no runtime started for a probe.
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
  CMD ["/usr/local/bin/wavix-agent", "health"]
ENTRYPOINT ["/usr/local/bin/wavix-agent"]
