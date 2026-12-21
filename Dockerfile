FROM rust:1.99.1-trixie AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
    cmake libclang-dev pkg-config libsqlite3-dev nasm \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY . .
ARG FEATURES=media,transcription
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/build/target \
    ./scripts/cargo build --release --locked --no-default-features --features "$FEATURES,libwebp-sys2?/static" \
    && install -m755 target/release/brazap /usr/local/bin/brazap

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates libsqlite3-0 libstdc++6 libgomp1 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 10001 --home-dir /data --create-home --shell /usr/sbin/nologin brazap
COPY --from=build /usr/local/bin/brazap /usr/local/bin/brazap
ENV BRAZAP_DATA_DIR=/data HOME=/data
USER 10001:10001
RUN /usr/local/bin/brazap --help >/dev/null
ENTRYPOINT ["/usr/local/bin/brazap"]
CMD ["--server", "--sync-port", "3790"]
