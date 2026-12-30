# The runtime contains the compiled Rust service and native media tools.
FROM rust:1.101.0-bookworm@sha256:2c873f08f668851095c2df73442a1a3097ba696d5a3ad46b05b52b69cf6b2e19 AS builder
WORKDIR /build
COPY rust-toolchain.toml ./
COPY Cargo.toml Cargo.lock build.rs ./
COPY crates/ ./crates/
COPY docs/assets/ ./docs/assets/
COPY src/ ./src/
COPY resources/ ./resources/
COPY skills/ ./skills/
ENV CARGO_NET_GIT_FETCH_WITH_CLI=true \
    CARGO_NET_RETRY=5
RUN rev="$(sed -nE 's|.*Lonami/grammers\.git".*rev = "([0-9a-f]{40})".*|\1|p' Cargo.toml | head -n 1)" \
    && test -n "$rev" \
    && mkdir -p "${CARGO_HOME:-/usr/local/cargo}/git/db/grammers-8937e3b5288aa015" \
    && git -C "${CARGO_HOME:-/usr/local/cargo}/git/db/grammers-8937e3b5288aa015" init --bare -q \
    && git -C "${CARGO_HOME:-/usr/local/cargo}/git/db/grammers-8937e3b5288aa015" fetch --depth 1 https://github.com/Lonami/grammers.git "$rev" \
    && git -C "${CARGO_HOME:-/usr/local/cargo}/git/db/grammers-8937e3b5288aa015" update-ref refs/heads/pinned "$rev" \
    && cargo build --locked --release --all-features --bin Numera-Telegram-mcp

FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c AS runtime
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
