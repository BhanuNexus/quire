# syntax=docker/dockerfile:1

FROM rust:1.101.0-slim-trixie AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p quire-sync-server

FROM debian:trixie-slim
RUN useradd --system --uid 10001 --home-dir /data quire && mkdir -p /data && chown quire /data
COPY --from=build /src/target/release/quire-sync-server /usr/local/bin/quire-sync-server
COPY LICENSE /usr/share/doc/quire-sync-server/LICENSE
COPY apps/quire-sync-server/healthcheck.sh /usr/local/bin/healthcheck
USER quire
WORKDIR /data
ENV QUIRE_SYNC_ADDR=0.0.0.0:8787 QUIRE_SYNC_DB=/data/quire-sync.sqlite
EXPOSE 8787
VOLUME ["/data"]
HEALTHCHECK --interval=30s --timeout=3s --start-period=10s CMD ["healthcheck"]
ENTRYPOINT ["quire-sync-server"]
