# syntax=docker/dockerfile:1

FROM rust:1.89-slim-bookworm AS builder
WORKDIR /src

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --release --locked -p forgetrace-cli

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --home-dir /data forgetrace

COPY --from=builder /src/target/release/forgetrace /usr/local/bin/forgetrace

RUN mkdir -p /data /etc/forgetrace && chown -R forgetrace:forgetrace /data
USER forgetrace
WORKDIR /data
VOLUME ["/data"]
EXPOSE 8080

ENTRYPOINT ["forgetrace"]
CMD ["serve", "--config", "/etc/forgetrace/forgetrace.toml"]
