# syntax=docker/dockerfile:1

FROM rust:1.101.0-bookworm AS builder
WORKDIR /src
COPY rust-toolchain.toml Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p opendisc-api

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin opendisc \
    && mkdir -p /data \
    && chown opendisc:opendisc /data
COPY --from=builder /src/target/release/opendisc-api /usr/local/bin/opendisc-api
ENV OPENDISC_BIND=0.0.0.0:3000
ENV OPENDISC_DATABASE=/data/opendisc.db
USER opendisc
EXPOSE 3000
VOLUME /data
STOPSIGNAL SIGINT
CMD ["opendisc-api"]
