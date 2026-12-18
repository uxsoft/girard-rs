# Girard relay, published as ghcr.io/uxsoft/girard-relay on each release.
# Dokploy also builds it for girard.uxsoft.app (compose.yaml).
# Build from the repository root:
#   docker build -f crates/relay/Dockerfile -t girard-relay .
# It serves plain HTTP on 8080; put a TLS-terminating proxy (Traefik on
# Dokploy) in front. It writes nothing, so it runs with --read-only. See
# docs/remote-control.md.

FROM rust:1-alpine AS build
# reqwest's rustls uses aws-lc-rs: aws-lc-sys compiles its C with cc on
# x86_64 and aarch64 musl, and falls back to CMake where cc can't.
RUN apk add --no-cache musl-dev cmake
WORKDIR /src
# Only the relay and its protocol crate: the workspace's `crates/*` then
# matches just these two, so the app's dependencies (GPUI, CEF, git crates)
# are never fetched. Versions still come from Cargo.lock.
COPY Cargo.toml Cargo.lock ./
COPY crates/remote_protocol crates/remote_protocol
COPY crates/relay crates/relay
RUN cargo build --release -p relay --bin girard-relay

FROM gcr.io/distroless/static-debian12:nonroot
COPY --from=build /src/target/release/girard-relay /girard-relay
EXPOSE 8080
USER nonroot
# The image has no shell or curl: the binary asks its own /healthz.
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s \
  CMD ["/girard-relay", "--healthcheck"]
ENTRYPOINT ["/girard-relay"]
