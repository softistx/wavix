# The Wavix relay image. Build from the repository root:
#   docker build -f crates/wavix-relay/Dockerfile -t wavix-relay .
# Both base images are pinned by digest; bump them together.

FROM rust:1.100-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS build
WORKDIR /src
RUN apt-get update \
 && apt-get install -y --no-install-recommends cmake \
 && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,sharing=locked \
    cargo build --release --locked -p wavix-relay \
 && cp target/release/wavix-relay /wavix-relay

# distroless/cc: glibc and libgcc only, no shell, runs as uid 65532.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
COPY --from=build /wavix-relay /usr/local/bin/wavix-relay
USER nonroot
# QUIC / WebTransport on UDP (above 1024: no capability needed), the HTTP and WebSocket listener, the ops port.
EXPOSE 4443/udp 8080/tcp 9100/tcp
ENV WAVIX_RELAY_BIND=0.0.0.0:4443 \
    WAVIX_RELAY_WEB_BIND=0.0.0.0:8080 \
    WAVIX_RELAY_OPS_BIND=0.0.0.0:9100
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/usr/local/bin/wavix-relay", "health"]
ENTRYPOINT ["/usr/local/bin/wavix-relay"]
