FROM rust:1.100.1-bookworm AS chef
RUN cargo install cargo-chef --locked --version 0.1.73
WORKDIR /src

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /src/recipe.json recipe.json
RUN cargo chef cook --release --locked --package rhizo-wiring --recipe-path recipe.json
COPY . .
RUN cargo build --release --locked --package rhizo-wiring

FROM debian:bookworm-slim AS runtime
COPY --from=builder /src/target/release/rhizo-wiring-sync /usr/local/bin/rhizo-wiring-sync
# The HTTP client does not start without any, even for plain local addresses.
COPY --from=builder /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/rhizo-wiring-sync"]
