# Built from the repository root: docker build -f crates/horizon-telemetry-server/Dockerfile .
FROM rust:1-slim AS build
WORKDIR /src
# The root manifest only for the shared crate's workspace settings (edition, lints).
COPY Cargo.toml Cargo.toml
# Every crate the server's Cargo.lock builds from a path (tests/test_service_images.py checks the list).
COPY crates/horizon-addresses crates/horizon-addresses
COPY crates/horizon-assets crates/horizon-assets
COPY crates/horizon-bench crates/horizon-bench
COPY crates/horizon-core crates/horizon-core
COPY crates/horizon-guest-stack crates/horizon-guest-stack
COPY crates/horizon-hooks crates/horizon-hooks
COPY crates/horizon-mod-api-macros crates/horizon-mod-api-macros
COPY crates/horizon-mod-runtime crates/horizon-mod-runtime
COPY crates/horizon-perf-format crates/horizon-perf-format
COPY crates/horizon-platform crates/horizon-platform
COPY crates/horizon-protocol crates/horizon-protocol
COPY crates/horizon-simd crates/horizon-simd
COPY crates/horizon-system crates/horizon-system
COPY crates/horizon-telemetry crates/horizon-telemetry
COPY crates/horizon-telemetry-server crates/horizon-telemetry-server
COPY crates/horizon-threads crates/horizon-threads
COPY crates/horizon-world crates/horizon-world
# The vendored mimalloc this workspace's Cargo.toml patches libmimalloc-sys to; without it the build has no such package.
COPY third_party/libmimalloc-sys third_party/libmimalloc-sys
RUN cargo build --release --locked --manifest-path crates/horizon-telemetry-server/Cargo.toml

FROM debian:stable-slim
COPY --from=build /src/crates/horizon-telemetry-server/target/release/horizon-telemetry-server /usr/local/bin/
# Behind Cloudflare (README "Hosting"): its edge sets CF-Connecting-IP to the client's address.
ENV HORIZON_TELEMETRY_DB=/data/telemetry.sqlite3 HORIZON_TELEMETRY_TRUST_PROXY=1 \
    HORIZON_TELEMETRY_CLIENT_IP_HEADER=cf-connecting-ip
CMD ["horizon-telemetry-server"]
