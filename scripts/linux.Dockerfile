# Build with: docker build --platform linux/arm64 (or linux/amd64) -f scripts/linux.Dockerfile .
FROM rust:bookworm
RUN apt-get update && apt-get install -y --no-install-recommends libasound2-dev pkg-config ffmpeg && rm -rf /var/lib/apt/lists/*
RUN rustup component add clippy
WORKDIR /src
