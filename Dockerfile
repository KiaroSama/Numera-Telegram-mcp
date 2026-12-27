# The runtime contains the compiled Rust service and native media tools.
FROM rust:1.100.1-bookworm AS builder
WORKDIR /build
COPY rust-toolchain.toml ./
# Bootstrap Rust 1.101.0 via rustup until docker.io/library/rust:1.101.0-bookworm is published.
RUN rustup toolchain install 1.101.0 --profile minimal --no-self-update \
    && rustup default 1.101.0
COPY Cargo.toml Cargo.lock build.rs ./
COPY docs/assets/ ./docs/assets/
COPY src/ ./src/
COPY resources/ ./resources/
ENV CARGO_NET_GIT_FETCH_WITH_CLI=true \
    CARGO_NET_RETRY=5
RUN mkdir -p "${CARGO_HOME:-/usr/local/cargo}/git/db/grammers-8937e3b5288aa015" \
    && git -C "${CARGO_HOME:-/usr/local/cargo}/git/db/grammers-8937e3b5288aa015" init --bare -q \
    && git -C "${CARGO_HOME:-/usr/local/cargo}/git/db/grammers-8937e3b5288aa015" fetch --depth 1 https://github.com/Lonami/grammers.git 24326e69044e08bd66e6eb3175f65903be6d1a10 \
    && git -C "${CARGO_HOME:-/usr/local/cargo}/git/db/grammers-8937e3b5288aa015" update-ref refs/heads/pinned 24326e69044e08bd66e6eb3175f65903be6d1a10 \
    && cargo build --locked --release --all-features --bin Numera-Telegram-mcp

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates ffmpeg libgcc-s1 libstdc++6 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 telegram \
    && useradd --uid 10001 --gid telegram --create-home telegram \
    && mkdir -p /data/state/numera-telegram-mcp \
    && chown -R telegram:telegram /data \
    && chmod 700 /data /data/state /data/state/numera-telegram-mcp
COPY --from=builder /build/target/release/Numera-Telegram-mcp /usr/local/bin/Numera-Telegram-mcp
USER 10001:10001
WORKDIR /data
ENV XDG_STATE_HOME=/data/state
VOLUME ["/data"]
ENTRYPOINT ["/usr/local/bin/Numera-Telegram-mcp"]
CMD ["serve"]
