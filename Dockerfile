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
# ort links ONNX Runtime statically on linux-gnu, so the binary needs only glibc + libstdc++.
RUN cargo build --release --locked --bin tonic-studio

# trixie (GCC 14 libstdc++): the static ONNX Runtime 1.31 that ort links needs GCC >= 13; bookworm (GCC 12) fails to link.
# distroless/cc: just glibc, libstdc++ and CA certificates (no shell, no package manager).
FROM gcr.io/distroless/cc-debian13 AS runtime
COPY --from=builder /app/target/release/tonic-studio /usr/local/bin/tonic-studio

# The folders `--drop-root` prepares, and all interfaces (the app alone binds loopback);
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
# The app runs as PUID:PGID (default 1000:1000), never as root; see drop_root in src/main.rs.
ENTRYPOINT ["/usr/local/bin/tonic-studio", "--drop-root"]
