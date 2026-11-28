# Girard relay. Build from the repository root:
#   docker build -f crates/relay/Dockerfile -t girard-relay .
# It serves plain HTTP on 8080; put a TLS-terminating proxy (Traefik on
# Dokploy) in front. See docs/remote-control.md.

FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
# Only the relay and its protocol crate: the workspace manifest is cut
# down to those two members, so the app's dependencies (GPUI, CEF, git
# crates) are never fetched. Versions still come from Cargo.lock.
COPY Cargo.toml Cargo.lock ./
COPY crates/remote_protocol crates/remote_protocol
COPY crates/relay crates/relay
RUN sed -i 's#^members = .*#members = ["crates/relay", "crates/remote_protocol"]#' Cargo.toml
RUN cargo build --release -p relay --bin girard-relay

FROM gcr.io/distroless/static-debian12:nonroot
COPY --from=build /src/target/release/girard-relay /girard-relay
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/girard-relay"]
