# syntax=docker/dockerfile:1

FROM rust:1.101-slim-trixie AS builder

WORKDIR /app
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    cargo build --release --locked -p server \
    && cp target/release/server /server

FROM debian:trixie-slim

RUN useradd --system --no-create-home --uid 10001 app
WORKDIR /app
COPY --from=builder /server ./server

USER app

# The binary listens on 127.0.0.1 by default, which nothing outside the container can reach.
ENV HOST=0.0.0.0
EXPOSE 8080

ENTRYPOINT ["/app/server"]
