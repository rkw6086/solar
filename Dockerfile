# syntax=docker/dockerfile:1
ARG RUST_VERSION=1.99.1
FROM rust:${RUST_VERSION}-bookworm AS build
WORKDIR /source
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY src-tauri ./src-tauri
ARG SOLAR_SOURCE_COMMIT
ENV SOLAR_SOURCE_COMMIT=${SOLAR_SOURCE_COMMIT} SOLAR_BUILD_CHANNEL=container

FROM build AS relay-build
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/source/target \
    cargo build --locked --release -p solar-relay && install target/release/solar-relay /solar-relay

FROM build AS orbit-build
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/source/target \
    cargo build --locked --release -p solar-orbit && install target/release/solar-orbit /solar-orbit

FROM build AS mcp-build
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/source/target \
    cargo build --locked --release -p solar-relay-mcp && install target/release/solar-relay-mcp /solar-relay-mcp

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 solar && useradd --uid 10001 --gid solar --home-dir /data solar \
    && install -d -o solar -g solar -m 0700 /data
ENV HOME=/data

FROM runtime AS relay
COPY --from=relay-build /solar-relay /usr/local/bin/solar-relay
USER 10001:10001
EXPOSE 8080
ENTRYPOINT ["solar-relay"]

FROM runtime AS mcp
COPY --from=mcp-build /solar-relay-mcp /usr/local/bin/solar-relay-mcp
USER 10001:10001
EXPOSE 8081
ENTRYPOINT ["solar-relay-mcp"]

FROM runtime AS orbit
RUN apt-get update && apt-get install -y --no-install-recommends bash git openssh-client \
    && rm -rf /var/lib/apt/lists/*
COPY --from=orbit-build /solar-orbit /usr/local/bin/solar-orbit
USER 10001:10001
ENTRYPOINT ["solar-orbit"]
CMD ["run"]
