# syntax=docker/dockerfile:1

FROM lukemathwalker/cargo-chef:latest-rust-1-trixie AS chef
WORKDIR /app

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /app/recipe.json recipe.json
# Dependencies only (cached layer). ort downloads a prebuilt ONNX Runtime and links it statically;
# mp3lame-encoder compiles LAME via cc.
RUN cargo chef cook --release --locked --recipe-path recipe.json
COPY . .
# ort links ONNX Runtime statically on linux-gnu; any libonnxruntime*.so (other ort setups) is copied too.
RUN cargo build --release --locked --bin tonic-studio \
 && mkdir -p /out/lib \
 && cp target/release/tonic-studio /out/ \
 && find target/release -maxdepth 1 -name 'libonnxruntime*.so*' -exec cp -a {} /out/lib/ \;

# trixie (GCC 14 libstdc++): the static ONNX Runtime 1.31 that ort links needs GCC >= 13; bookworm (GCC 12) fails to link.
FROM debian:trixie-slim AS runtime
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates libstdc++6 \
 && rm -rf /var/lib/apt/lists/* \
 && mkdir -p /models /data /output
COPY --from=builder /out/lib/ /usr/local/lib/
COPY --from=builder /out/tonic-studio /usr/local/bin/tonic-studio
COPY --chmod=755 docker-entrypoint.sh /usr/local/bin/
RUN ldconfig

# The folders the entrypoint prepares, and all interfaces (the app alone binds loopback);
# every other setting defaults in the app (see README).
ENV MODELS_DIR=/models \
    DATA_DIR=/data \
    OUTPUT_DIR=/output \
    HOST=0.0.0.0

WORKDIR /data
EXPOSE 7788
VOLUME ["/models", "/data", "/output"]
# Long start period: first run downloads ~400 MB of models (slow links included); a pass ends it early.
HEALTHCHECK --interval=30s --timeout=5s --start-period=1800s \
  CMD ["/usr/local/bin/tonic-studio", "--healthcheck"]
# The app runs as PUID:PGID (default 1000:1000), never as root; see docker-entrypoint.sh.
ENTRYPOINT ["/usr/local/bin/docker-entrypoint.sh"]
CMD ["/usr/local/bin/tonic-studio"]
